//! End-to-end integration tests for CrossPaste Cloud Clipboard Phase 3 (media, files, R2
//! streaming AEAD transfer, progressive image thumbnails, LAN `LOADING` failure cloud takeover,
//! single-package folder archives, security rejections, and quota/limit error feedback).
//!
//! Exercises real [`AppModule`] instances with [`HttpCloudAccountClient`], [`HttpCloudSyncApi`],
//! [`HttpCloudBlobTransferClient`], [`CloudOutbox`], [`CloudListener`],
//! [`CloudBlobDownloadManager`], [`CloudSyncCoordinator`], [`CloudRemoteIngestGuard`], and
//! [`PushSessionManager`] against an in-process Stage B mock `crosspaste-cloud` API + WebSocket
//! server and a separate disk-backed mock R2 presigned object-storage server.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use bytes::Bytes;
use crosspaste_app::account::{CloudLinkState, CloudResult, HttpCloudAccountClient};
use crosspaste_app::app_module::AppModule;
use crosspaste_app::bootstrap::Bootstrap;
use crosspaste_app::config::{AppConfig, ConfigManager};
use crosspaste_app::state::AppState;
use crosspaste_app::sync::TargetSelection;
use crosspaste_app::sync::cloud::{
    CloudArchiveErrorReason, CloudEnqueueOutcome, CloudSyncNotice, CloudSyncOutboundBridge,
    is_cloud_thumb_file_name,
};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::file_utils::get_file_info_tree;
use crosspaste_core::paste::{
    FileInfoTree, PasteCollection, PasteCoordinate, PasteData, PasteItem, PasteType, create,
    paste_state,
};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobDescriptor, CloudBlobKind, CloudItemPayloadV1, DEFAULT_CHUNK_SIZE_BYTES,
    compute_sha256_hex_and_size, encrypt_blob_v2, encrypt_payload_v1,
};
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::path::{AppFileType, create_paste_relative_path};
use crosspaste_storage::sync::ConnectInfo;
use futures_util::{SinkExt, StreamExt};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

// ============================================================================
// In-process Stage B mock crosspaste-cloud + separate disk-backed mock R2
// ============================================================================

#[derive(Clone)]
struct MockDeviceRecord {
    device_id: String,
    app_instance_id: String,
    name: String,
    platform: String,
    created_at: i64,
    last_seen_at: Option<i64>,
    is_owner: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct MockBlobDecl {
    idx: i32,
    cipher_size: i64,
}

#[derive(Clone)]
struct MockCloudItemRecord {
    item_id: String,
    seq: i64,
    kind: String,
    origin_device_id: String,
    origin_app_instance_id: Option<String>,
    key_id: String,
    cipher_size: i64,
    inline_cipher: Option<String>,
    blob_count: i32,
    blobs: Vec<MockBlobDecl>,
    ready: bool,
    created_at: i64,
    deleted: bool,
}

impl MockCloudItemRecord {
    fn to_json(&self) -> Value {
        json!({
            "itemId": self.item_id,
            "seq": self.seq,
            "kind": self.kind,
            "originDeviceId": self.origin_device_id,
            "originAppInstanceId": self.origin_app_instance_id,
            "keyId": self.key_id,
            "cipherSize": self.cipher_size,
            "inlineCipher": if self.deleted {
                Value::Null
            } else {
                self.inline_cipher.clone().map(Value::String).unwrap_or(Value::Null)
            },
            "blobCount": self.blob_count,
            "createdAt": self.created_at,
            "deleted": self.deleted,
        })
    }
}

#[derive(Clone)]
struct InjectedPutError {
    status: StatusCode,
    code: String,
    message: String,
}

struct MockStageBState {
    account_id: String,
    email: String,
    plan: Mutex<String>,
    key_id: String,
    content_key: [u8; 32],
    next_seq: AtomicI64,
    next_device_num: AtomicUsize,
    devices: Mutex<HashMap<String, MockDeviceRecord>>,
    tokens: Mutex<HashMap<String, String>>,
    items: Mutex<HashMap<String, MockCloudItemRecord>>,
    ws_clients: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<String>>>>,
    r2_base_url: String,
    r2_dir: PathBuf,
    // Metrics
    put_item_calls: AtomicUsize,
    patch_manifest_calls: AtomicUsize,
    complete_item_calls: AtomicUsize,
    downloads_api_calls: AtomicUsize,
    r2_put_calls: AtomicUsize,
    r2_get_calls: AtomicUsize,
    r2_range_206_calls: AtomicUsize,
    r2_saw_auth_header: AtomicBool,
    // Fault injection
    next_put_error: Mutex<Option<InjectedPutError>>,
    drop_response_after_persisting_next_put: AtomicBool,
    fail_next_r2_puts: AtomicUsize,
    truncate_next_get_at_bytes: AtomicU64,
}

impl MockStageBState {
    fn new(r2_base_url: String, r2_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            account_id: "acc-stage-b".to_owned(),
            email: "stageb@crosspaste.test".to_owned(),
            plan: Mutex::new("cloud_monthly".to_owned()),
            key_id: "key-stage-b-v1".to_owned(),
            content_key: [0x5Au8; 32],
            next_seq: AtomicI64::new(0),
            next_device_num: AtomicUsize::new(0),
            devices: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            items: Mutex::new(HashMap::new()),
            ws_clients: Mutex::new(HashMap::new()),
            r2_base_url,
            r2_dir,
            put_item_calls: AtomicUsize::new(0),
            patch_manifest_calls: AtomicUsize::new(0),
            complete_item_calls: AtomicUsize::new(0),
            downloads_api_calls: AtomicUsize::new(0),
            r2_put_calls: AtomicUsize::new(0),
            r2_get_calls: AtomicUsize::new(0),
            r2_range_206_calls: AtomicUsize::new(0),
            r2_saw_auth_header: AtomicBool::new(false),
            next_put_error: Mutex::new(None),
            drop_response_after_persisting_next_put: AtomicBool::new(false),
            fail_next_r2_puts: AtomicUsize::new(0),
            truncate_next_get_at_bytes: AtomicU64::new(0),
        })
    }

    fn blob_disk_path(&self, item_id: &str, blob_idx: i32) -> PathBuf {
        let safe_id: String = item_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.r2_dir.join(format!("{safe_id}__{blob_idx}.blob"))
    }

    fn now_secs() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    fn bearer_device_id(&self, headers: &HeaderMap) -> Option<String> {
        let auth = headers.get("authorization")?.to_str().ok()?;
        let token = auth.strip_prefix("Bearer ")?;
        self.tokens.lock().unwrap().get(token).cloned()
    }

    fn broadcast_seq(&self, seq: i64) {
        let text = json!({ "type": "seq", "seq": seq }).to_string();
        let mut clients = self.ws_clients.lock().unwrap();
        for senders in clients.values_mut() {
            senders.retain(|tx| tx.send(text.clone()).is_ok());
        }
    }

    fn inject_ready_item_with_blobs(
        &self,
        origin_device_id: &str,
        origin_app_instance_id: &str,
        kind: &str,
        payload: &CloudItemPayloadV1,
        blob_cipher_files: Vec<(i32, PathBuf)>,
    ) -> i64 {
        let inline_cipher = encrypt_payload_v1(
            &self.content_key,
            &self.account_id,
            payload,
            &payload.paste_uuid,
            false,
        )
        .unwrap();
        let mut blob_decls = Vec::new();
        let mut total_cipher_size = inline_cipher.len() as i64;
        for (idx, src_cipher_path) in blob_cipher_files {
            let dst = self.blob_disk_path(&payload.paste_uuid, idx);
            fs::copy(&src_cipher_path, &dst).unwrap();
            let size = fs::metadata(&dst).unwrap().len() as i64;
            total_cipher_size += size;
            blob_decls.push(MockBlobDecl {
                idx,
                cipher_size: size,
            });
        }
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let rec = MockCloudItemRecord {
            item_id: payload.paste_uuid.clone(),
            seq,
            kind: kind.to_owned(),
            origin_device_id: origin_device_id.to_owned(),
            origin_app_instance_id: Some(origin_app_instance_id.to_owned()),
            key_id: self.key_id.clone(),
            cipher_size: total_cipher_size,
            inline_cipher: Some(base64_encode(&inline_cipher)),
            blob_count: blob_decls.len() as i32,
            blobs: blob_decls,
            ready: true,
            created_at: Self::now_secs(),
            deleted: false,
        };
        self.items
            .lock()
            .unwrap()
            .insert(payload.paste_uuid.clone(), rec);
        self.broadcast_seq(seq);
        seq
    }

    fn reset_counters(&self) {
        self.put_item_calls.store(0, Ordering::SeqCst);
        self.patch_manifest_calls.store(0, Ordering::SeqCst);
        self.complete_item_calls.store(0, Ordering::SeqCst);
        self.downloads_api_calls.store(0, Ordering::SeqCst);
        self.r2_put_calls.store(0, Ordering::SeqCst);
        self.r2_get_calls.store(0, Ordering::SeqCst);
        self.r2_range_206_calls.store(0, Ordering::SeqCst);
    }
}

struct MockStageBServer {
    api_base_url: String,
    state: Arc<MockStageBState>,
    _r2_dir: tempfile::TempDir,
    api_task: tokio::task::JoinHandle<()>,
    r2_task: tokio::task::JoinHandle<()>,
}

impl Drop for MockStageBServer {
    fn drop(&mut self) {
        self.api_task.abort();
        self.r2_task.abort();
    }
}

impl MockStageBServer {
    async fn start() -> Self {
        let r2_dir = tempfile::tempdir().unwrap();
        let r2_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let r2_addr = r2_listener.local_addr().unwrap();
        let r2_base_url = format!("http://{r2_addr}");

        let state = MockStageBState::new(r2_base_url, r2_dir.path().to_path_buf());

        let r2_app = Router::new()
            .route(
                "/r2/{item_id}/{blob_idx}",
                put(r2_put_blob)
                    .get(r2_get_blob)
                    .layer(DefaultBodyLimit::disable()),
            )
            .with_state(state.clone());

        let api_app = Router::new()
            .route("/v1/auth/code/start", post(api_code_start))
            .route("/v1/auth/code/verify", post(api_code_verify))
            .route("/v1/auth/device-token", post(api_device_token))
            .route("/v1/account", get(api_get_account))
            .route("/v1/account/content-key", get(api_get_content_key))
            .route("/v1/devices", get(api_list_devices))
            .route(
                "/v1/items",
                get(api_list_items).layer(DefaultBodyLimit::disable()),
            )
            .route(
                "/v1/items/{item_id}",
                put(api_put_item)
                    .get(api_get_item)
                    .delete(api_delete_item)
                    .layer(DefaultBodyLimit::disable()),
            )
            .route("/v1/items/{item_id}/complete", post(api_complete_item))
            .route("/v1/items/{item_id}/downloads", post(api_item_downloads))
            .route("/v1/items/{item_id}/manifest", patch(api_patch_manifest))
            .route("/v1/sync/ws", get(api_sync_ws))
            .with_state(state.clone());

        let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_addr = api_listener.local_addr().unwrap();

        let r2_task = tokio::spawn(async move {
            let _ = axum::serve(r2_listener, r2_app).await;
        });
        let api_task = tokio::spawn(async move {
            let _ = axum::serve(api_listener, api_app).await;
        });

        Self {
            api_base_url: format!("http://{api_addr}"),
            state,
            _r2_dir: r2_dir,
            api_task,
            r2_task,
        }
    }
}

// ---- Mock R2 object storage handlers (disk-backed streaming, zero OOM) ----

async fn r2_put_blob(
    State(state): State<Arc<MockStageBState>>,
    AxumPath((item_id, blob_idx)): AxumPath<(String, i32)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if headers.contains_key(header::AUTHORIZATION) {
        state.r2_saw_auth_header.store(true, Ordering::SeqCst);
    }
    let mut fail_left = state.fail_next_r2_puts.load(Ordering::SeqCst);
    while fail_left > 0 {
        match state.fail_next_r2_puts.compare_exchange(
            fail_left,
            fail_left - 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "injected transient R2 PUT failure",
                )
                    .into_response();
            }
            Err(cur) => fail_left = cur,
        }
    }
    let expected_len = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let path = state.blob_disk_path(&item_id, blob_idx);
    let tmp = path.with_extension("uploading");
    let mut file = match tokio::fs::File::create(&tmp).await {
        Ok(f) => f,
        Err(err) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
        }
    };
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                written += bytes.len() as u64;
                if let Err(err) = file.write_all(&bytes).await {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
                }
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return (StatusCode::BAD_REQUEST, err.to_string()).into_response();
            }
        }
    }
    if let Err(err) = file.flush().await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    drop(file);

    if let Some(expected) = expected_len
        && written != expected
    {
        let _ = tokio::fs::remove_file(&tmp).await;
        return (
            StatusCode::BAD_REQUEST,
            format!("Content-Length mismatch: expected {expected}, received {written}"),
        )
            .into_response();
    }

    if let Err(err) = tokio::fs::rename(&tmp, &path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    state.r2_put_calls.fetch_add(1, Ordering::SeqCst);
    StatusCode::OK.into_response()
}

async fn r2_get_blob(
    State(state): State<Arc<MockStageBState>>,
    AxumPath((item_id, blob_idx)): AxumPath<(String, i32)>,
    headers: HeaderMap,
) -> Response {
    if headers.contains_key(header::AUTHORIZATION) {
        state.r2_saw_auth_header.store(true, Ordering::SeqCst);
    }
    state.r2_get_calls.fetch_add(1, Ordering::SeqCst);
    let path = state.blob_disk_path(&item_id, blob_idx);
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let total_len = meta.len();

    let mut start_offset: u64 = 0;
    let mut is_range = false;
    if let Some(range_val) = headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        && let Some(spec) = range_val.strip_prefix("bytes=")
        && let Some(start_str) = spec.split('-').next()
        && let Ok(parsed) = start_str.parse::<u64>()
    {
        if parsed >= total_len && total_len > 0 {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }
        start_offset = parsed;
        is_range = true;
    }

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    if start_offset > 0
        && let Err(err) = file.seek(SeekFrom::Start(start_offset)).await
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }

    let remaining_total = total_len.saturating_sub(start_offset);
    let truncate_after = if start_offset == 0 {
        state.truncate_next_get_at_bytes.swap(0, Ordering::SeqCst)
    } else {
        0
    };

    let stream = futures_util::stream::unfold(
        (file, 0u64, truncate_after),
        |(mut file, mut sent, truncate_after)| async move {
            let mut buf = vec![0u8; 64 * 1024];
            if truncate_after > 0 && sent >= truncate_after {
                return Some((
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "injected mid-stream truncation",
                    )),
                    (file, sent, 0),
                ));
            }
            let max_read = if truncate_after > 0 {
                (truncate_after - sent).min(buf.len() as u64) as usize
            } else {
                buf.len()
            };
            match file.read(&mut buf[..max_read]).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    sent += n as u64;
                    Some((Ok(Bytes::from(buf)), (file, sent, truncate_after)))
                }
                Err(err) => Some((Err(err), (file, sent, 0))),
            }
        },
    );

    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, remaining_total.to_string())
        .header(header::ACCEPT_RANGES, "bytes");

    if is_range {
        state.r2_range_206_calls.fetch_add(1, Ordering::SeqCst);
        let end = total_len.saturating_sub(1);
        builder = builder.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start_offset}-{end}/{total_len}"),
        );
    } else {
        builder = builder.status(StatusCode::OK);
    }

    builder.body(Body::from_stream(stream)).unwrap()
}

// ---- Mock crosspaste-cloud API handlers (Stage B OpenAPI contract) ----

async fn api_code_start() -> impl IntoResponse {
    Json(json!({
        "challengeId": "chg-stage-b",
        "expiresInSeconds": 300,
        "retryAfterSeconds": 60
    }))
}

async fn api_code_verify(
    State(state): State<Arc<MockStageBState>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let device = &body["device"];
    let app_instance_id = device["appInstanceId"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let name = device["name"].as_str().unwrap_or("Desktop").to_owned();
    let platform = device["platform"].as_str().unwrap_or("macos").to_owned();
    let num = state.next_device_num.fetch_add(1, Ordering::SeqCst) + 1;
    let device_id = format!("dev-{num}");
    let is_owner = num == 1;
    let now = MockStageBState::now_secs();
    state.devices.lock().unwrap().insert(
        device_id.clone(),
        MockDeviceRecord {
            device_id: device_id.clone(),
            app_instance_id,
            name,
            platform,
            created_at: now,
            last_seen_at: Some(now),
            is_owner,
        },
    );
    let token = format!("jwt-{device_id}-{num}");
    state
        .tokens
        .lock()
        .unwrap()
        .insert(token.clone(), device_id.clone());
    let plan = state.plan.lock().unwrap().clone();
    Json(json!({
        "accountId": state.account_id,
        "deviceId": device_id,
        "isNewAccount": false,
        "token": {
            "accessToken": token,
            "expiresIn": 3600,
            "plan": plan,
            "quota": {
                "storageBytes": 1073741824_i64,
                "maxItemBytes": 104857600_i64,
                "retentionDays": 30
            }
        }
    }))
}

async fn api_device_token(
    State(state): State<Arc<MockStageBState>>,
    Json(body): Json<Value>,
) -> Response {
    let device_id = body["deviceId"].as_str().unwrap_or("").to_owned();
    if !state.devices.lock().unwrap().contains_key(&device_id) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"code": "device_revoked", "message": "Device revoked"})),
        )
            .into_response();
    }
    let now = MockStageBState::now_secs();
    let token = format!("jwt-{device_id}-refreshed-{now}");
    state
        .tokens
        .lock()
        .unwrap()
        .insert(token.clone(), device_id);
    let plan = state.plan.lock().unwrap().clone();
    Json(json!({
        "accessToken": token,
        "expiresIn": 3600,
        "plan": plan,
        "quota": {
            "storageBytes": 1073741824_i64,
            "maxItemBytes": 104857600_i64,
            "retentionDays": 30
        }
    }))
    .into_response()
}

async fn api_get_account(
    State(state): State<Arc<MockStageBState>>,
    headers: HeaderMap,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let plan = state.plan.lock().unwrap().clone();
    Json(json!({
        "accountId": state.account_id,
        "plan": plan,
        "entitlementEndsAt": Value::Null,
        "entitlements": [],
        "quota": {
            "storageBytes": 1073741824_i64,
            "maxItemBytes": 104857600_i64,
            "retentionDays": 30
        },
        "usedBytes": 0,
        "identities": [{"provider": "email", "subject": state.email}]
    }))
    .into_response()
}

async fn api_get_content_key(
    State(state): State<Arc<MockStageBState>>,
    headers: HeaderMap,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({
        "keyId": state.key_id,
        "key": base64_encode(&state.content_key),
        "algorithm": "AES-256-GCM",
        "createdAt": MockStageBState::now_secs()
    }))
    .into_response()
}

async fn api_list_devices(
    State(state): State<Arc<MockStageBState>>,
    headers: HeaderMap,
) -> Response {
    let Some(caller_id) = state.bearer_device_id(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let list: Vec<Value> = state
        .devices
        .lock()
        .unwrap()
        .values()
        .map(|d| {
            json!({
                "deviceId": d.device_id,
                "appInstanceId": d.app_instance_id,
                "name": d.name,
                "platform": d.platform,
                "createdAt": d.created_at,
                "lastSeenAt": d.last_seen_at,
                "online": true,
                "isCurrent": d.device_id == caller_id,
                "isOwner": d.is_owner,
            })
        })
        .collect();
    Json(json!({ "devices": list })).into_response()
}

async fn api_put_item(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let Some(caller_id) = state.bearer_device_id(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    state.put_item_calls.fetch_add(1, Ordering::SeqCst);

    if let Some(err) = state.next_put_error.lock().unwrap().take() {
        return (
            err.status,
            Json(json!({
                "code": err.code,
                "message": err.message,
            })),
        )
            .into_response();
    }

    let origin_app_id = state
        .devices
        .lock()
        .unwrap()
        .get(&caller_id)
        .map(|d| d.app_instance_id.clone());

    let kind = body["kind"].as_str().unwrap_or("text").to_owned();
    let key_id = body["keyId"].as_str().unwrap_or(&state.key_id).to_owned();
    let inline_cipher = body["inlineCipher"].as_str().map(str::to_owned);
    let inline_size = inline_cipher
        .as_deref()
        .and_then(|b64| base64_decode(b64).ok())
        .map_or(0, |v| v.len() as i64);

    let blobs_val = body["blobs"].as_array().cloned().unwrap_or_default();
    let mut decls = Vec::new();
    let mut uploads = Vec::new();
    let mut total_cipher_size = inline_size;
    let expires_at = MockStageBState::now_secs() + 900;

    for b in &blobs_val {
        let idx = b["idx"].as_i64().unwrap_or(0) as i32;
        let cipher_size = b["cipherSize"].as_i64().unwrap_or(0);
        total_cipher_size += cipher_size;
        decls.push(MockBlobDecl { idx, cipher_size });
        uploads.push(json!({
            "idx": idx,
            "method": "PUT",
            "url": format!("{}/r2/{}/{}", state.r2_base_url, item_id, idx),
            "headers": {
                "Content-Type": "application/octet-stream"
            },
            "expiresAt": expires_at,
        }));
    }

    let mut items = state.items.lock().unwrap();
    if let Some(existing) = items.get(&item_id) {
        if existing.deleted {
            return (
                StatusCode::CONFLICT,
                Json(json!({"code": "item_deleted", "message": "Item was deleted"})),
            )
                .into_response();
        }
        // Mirror Stage B `AccountHub.ts` `putMatchesExisting`: idempotent PUT replay MUST match
        // origin device, kind, keyId, total ciphertext size, byte-exact inlineCipher, and blobs.
        let matches = existing.origin_device_id == caller_id
            && existing.kind == kind
            && existing.key_id == key_id
            && existing.blob_count == decls.len() as i32
            && existing.cipher_size == total_cipher_size
            && existing.inline_cipher == inline_cipher
            && existing.blobs == decls;
        if !matches {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "code": "conflict",
                    "message": "itemId already exists with a different origin device or content"
                })),
            )
                .into_response();
        }
        if existing.ready {
            return Json(json!({
                "itemId": item_id,
                "complete": true,
                "seq": existing.seq,
                "uploads": [],
            }))
            .into_response();
        }
        return Json(json!({
            "itemId": item_id,
            "complete": false,
            "seq": Value::Null,
            "uploads": uploads,
        }))
        .into_response();
    }

    // Mirror Stage B `AccountHub.ts` / `quota.ts`: enforce total ciphertext <= maxItemBytes (100 MiB).
    const MAX_ITEM_CIPHER_BYTES: i64 = 104_857_600;
    if total_cipher_size > MAX_ITEM_CIPHER_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "code": "item_too_large",
                "message": "item ciphertext exceeds maxItemBytes limit"
            })),
        )
            .into_response();
    }

    let complete = decls.is_empty();
    let seq = if complete {
        Some(state.next_seq.fetch_add(1, Ordering::SeqCst) + 1)
    } else {
        None
    };
    let now = MockStageBState::now_secs();
    items.insert(
        item_id.clone(),
        MockCloudItemRecord {
            item_id: item_id.clone(),
            seq: seq.unwrap_or(0),
            kind,
            origin_device_id: caller_id,
            origin_app_instance_id: origin_app_id,
            key_id,
            cipher_size: total_cipher_size,
            inline_cipher,
            blob_count: decls.len() as i32,
            blobs: decls,
            ready: complete,
            created_at: now,
            deleted: false,
        },
    );
    drop(items);

    // Fault injection: simulate the first PUT succeeding on the server (creating a pending row)
    // while its HTTP response fails with 503 before reaching the client, verifying byte-exact
    // idempotent PUT replay on retry.
    if state
        .drop_response_after_persisting_next_put
        .swap(false, Ordering::SeqCst)
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "code": "upstream_unavailable",
                "message": "simulated dropped PUT response after server persisted pending row"
            })),
        )
            .into_response();
    }

    if let Some(s) = seq {
        state.broadcast_seq(s);
    }

    Json(json!({
        "itemId": item_id,
        "complete": complete,
        "seq": seq,
        "uploads": uploads,
    }))
    .into_response()
}

async fn api_complete_item(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.complete_item_calls.fetch_add(1, Ordering::SeqCst);

    let mut items = state.items.lock().unwrap();
    let Some(item) = items.get_mut(&item_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "not_found", "message": "Item not found"})),
        )
            .into_response();
    };
    if item.deleted {
        return (
            StatusCode::CONFLICT,
            Json(json!({"code": "item_deleted", "message": "Item deleted"})),
        )
            .into_response();
    }

    let mut missing = Vec::new();
    for b in &item.blobs {
        let p = state.blob_disk_path(&item_id, b.idx);
        match fs::metadata(&p) {
            Ok(meta) if meta.len() as i64 == b.cipher_size => {}
            _ => missing.push(b.idx),
        }
    }
    if !missing.is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "blobs_incomplete",
                "message": "Missing blobs",
                "missing": missing,
            })),
        )
            .into_response();
    }

    let seq = if item.ready {
        item.seq
    } else {
        let next = state.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        item.seq = next;
        item.ready = true;
        next
    };
    drop(items);

    state.broadcast_seq(seq);
    Json(json!({ "seq": seq })).into_response()
}

async fn api_item_downloads(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.downloads_api_calls.fetch_add(1, Ordering::SeqCst);

    let items = state.items.lock().unwrap();
    let Some(item) = items.get(&item_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "not_found", "message": "Item not found"})),
        )
            .into_response();
    };
    if item.deleted {
        return (
            StatusCode::CONFLICT,
            Json(json!({"code": "item_deleted", "message": "Item deleted"})),
        )
            .into_response();
    }
    let expires_at = MockStageBState::now_secs() + 900;
    let blobs: Vec<Value> = item
        .blobs
        .iter()
        .map(|b| {
            json!({
                "idx": b.idx,
                "url": format!("{}/r2/{}/{}", state.r2_base_url, item_id, b.idx),
                "cipherSize": b.cipher_size,
                "expiresAt": expires_at,
            })
        })
        .collect();
    Json(json!({ "blobs": blobs })).into_response()
}

#[derive(Deserialize)]
struct ListItemsQuery {
    after: Option<i64>,
    limit: Option<usize>,
}

async fn api_list_items(
    State(state): State<Arc<MockStageBState>>,
    headers: HeaderMap,
    Query(query): Query<ListItemsQuery>,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let after = query.after.unwrap_or(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let mut ready_items: Vec<MockCloudItemRecord> = state
        .items
        .lock()
        .unwrap()
        .values()
        .filter(|it| it.ready && it.seq > after)
        .cloned()
        .collect();
    ready_items.sort_by_key(|it| it.seq);
    let has_more = ready_items.len() > limit;
    ready_items.truncate(limit);
    let next_after = ready_items.last().map_or(after, |it| it.seq);
    let items_json: Vec<Value> = ready_items
        .iter()
        .map(MockCloudItemRecord::to_json)
        .collect();
    Json(json!({
        "items": items_json,
        "nextAfter": next_after,
        "hasMore": has_more,
    }))
    .into_response()
}

async fn api_get_item(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let items = state.items.lock().unwrap();
    let Some(item) = items.get(&item_id).filter(|it| it.ready) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "not_found", "message": "Item not found"})),
        )
            .into_response();
    };
    Json(item.to_json()).into_response()
}

async fn api_patch_manifest(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if state.bearer_device_id(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.patch_manifest_calls.fetch_add(1, Ordering::SeqCst);
    let expected_seq = body["expectedSeq"].as_i64().unwrap_or(0);
    let inline_cipher = body["inlineCipher"].as_str().map(str::to_owned);
    let mut items = state.items.lock().unwrap();
    let Some(item) = items.get_mut(&item_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "not_found", "message": "Item not found"})),
        )
            .into_response();
    };
    if item.deleted {
        return (
            StatusCode::CONFLICT,
            Json(json!({"code": "item_deleted", "message": "Item deleted"})),
        )
            .into_response();
    }
    if item.seq != expected_seq {
        return (
            StatusCode::CONFLICT,
            Json(json!({"code": "seq_conflict", "message": "Sequence conflict"})),
        )
            .into_response();
    }
    let next_seq = state.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
    item.seq = next_seq;
    item.inline_cipher = inline_cipher;
    drop(items);
    state.broadcast_seq(next_seq);
    Json(json!({ "itemId": item_id, "seq": next_seq })).into_response()
}

async fn api_delete_item(
    State(state): State<Arc<MockStageBState>>,
    AxumPath(item_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let Some(caller_id) = state.bearer_device_id(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let next_seq = state.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let mut items = state.items.lock().unwrap();
    let entry = items
        .entry(item_id.clone())
        .or_insert_with(|| MockCloudItemRecord {
            item_id: item_id.clone(),
            seq: next_seq,
            kind: "text".to_owned(),
            origin_device_id: caller_id,
            origin_app_instance_id: None,
            key_id: state.key_id.clone(),
            cipher_size: 0,
            inline_cipher: None,
            blob_count: 0,
            blobs: Vec::new(),
            ready: true,
            created_at: MockStageBState::now_secs(),
            deleted: true,
        });
    entry.deleted = true;
    entry.ready = true;
    entry.seq = next_seq;
    entry.inline_cipher = None;
    drop(items);
    state.broadcast_seq(next_seq);
    StatusCode::NO_CONTENT.into_response()
}

async fn api_sync_ws(
    State(state): State<Arc<MockStageBState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(device_id) = state.bearer_device_id(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.on_upgrade(move |socket| handle_ws_client(socket, state, device_id))
}

async fn handle_ws_client(socket: WebSocket, state: Arc<MockStageBState>, device_id: String) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    state
        .ws_clients
        .lock()
        .unwrap()
        .entry(device_id)
        .or_default()
        .push(tx.clone());

    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sink.send(AxumWsMessage::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(frame)) = stream.next().await {
        match frame {
            AxumWsMessage::Text(txt) => {
                if txt.contains("\"ping\"") {
                    let _ = tx.send(r#"{"type":"pong"}"#.to_owned());
                }
            }
            AxumWsMessage::Close(_) => break,
            _ => {}
        }
    }
    send_task.abort();
}

// ============================================================================
// Desktop test harness helpers
// ============================================================================

struct TestDesktop {
    _dir: tempfile::TempDir,
    app: AppModule,
    id: String,
    next_src_id: AtomicI64,
}

impl TestDesktop {
    async fn start_with_cloud(
        cloud_api_base: &str,
        configure: impl FnOnce(&mut AppConfig),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.sync.port = 0;
        config.sync.enable_discovery = false;
        config.sync.enable_cloud_sync = true;
        config.sync.enable_cloud_history_backup = false;
        config.pasteboard.listening = false;
        // Keep 100 MB test files inside isolated managed storage instead of touching ~/Downloads.
        config.sync.max_backup_file_size_mib = 128;
        configure(&mut config);

        let app_instance_id = format!("desk-{}", uuid::Uuid::new_v4());
        let key_pair = SecureKeyPair::generate();
        let tls_identity = TlsIdentity::generate();
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), config.clone()));
        let account_client = Arc::new(HttpCloudAccountClient::with_base_url(cm, cloud_api_base));

        let mut app = AppModule::new_with_cloud_client(
            Bootstrap {
                user_dir: dir.path().to_path_buf(),
                data_dir: dir.path().to_path_buf(),
                app_instance_id: app_instance_id.clone(),
                secure_key_pair: key_pair,
                tls_identity,
                config,
                state: AppState::default(),
            },
            None,
            account_client,
        )
        .unwrap();
        let _ = app.start().await.unwrap();
        Self {
            _dir: dir,
            app,
            id: app_instance_id,
            next_src_id: AtomicI64::new(10_000),
        }
    }

    async fn sign_in(&self, email: &str) {
        let start = self.app.cloud_session().start_email_code(email).await;
        let challenge_id = match start {
            CloudResult::Ok(resp) => resp.challenge_id,
            other => panic!("start_email_code failed: {other:?}"),
        };
        let verify = self
            .app
            .cloud_session()
            .verify_email_code(email, &challenge_id, "123456")
            .await;
        assert!(
            matches!(verify, CloudResult::Ok(_)),
            "verify_email_code failed: {verify:?}"
        );
        self.app.account_device_registry().trigger_refresh_now();
    }

    async fn wait_ws_connected(&self) {
        wait_until("ws connected", Duration::from_secs(10), || async {
            self.app
                .cloud_sync_coordinator()
                .cloud_link()
                .current_state()
                == CloudLinkState::Connected
        })
        .await;
    }

    async fn wait_sees_device(&self, peer_app_id: &str) {
        self.app.account_device_registry().trigger_refresh_now();
        wait_until(
            "account registry sees peer",
            Duration::from_secs(10),
            || async {
                self.app
                    .account_device_registry()
                    .current_snapshot()
                    .devices
                    .iter()
                    .any(|d| d.app_instance_id == peer_app_id)
            },
        )
        .await;
    }
}

async fn wait_until<F, Fut>(label: &str, timeout: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for: {label}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ============================================================================
// Pure-Rust fast valid uncompressed PNG writer (20+ MB real image in < 80 ms)
// ============================================================================

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_png_chunk(out: &mut impl Write, chunk_type: &[u8; 4], data: &[u8]) -> io::Result<()> {
    out.write_all(&(data.len() as u32).to_be_bytes())?;
    out.write_all(chunk_type)?;
    out.write_all(data)?;
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.write_all(&crc32(&crc_input).to_be_bytes())?;
    Ok(())
}

/// Writes a 100% standards-compliant uncompressed RGB PNG (`width x height`) using zlib stored
/// blocks (`BTYPE=00`) so a ~20.9 MB valid image (`2400 x 2900`) is written in ~50 ms and decoded
/// cleanly by macOS CoreGraphics / Windows WIC / Linux image decoders.
fn write_uncompressed_rgb_png(path: &Path, width: u32, height: u32) -> io::Result<u64> {
    let mut file = io::BufWriter::new(File::create(path)?);
    file.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // color type: Truecolor RGB
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    write_png_chunk(&mut file, b"IHDR", &ihdr)?;

    let row_len = 1usize + (width as usize) * 3;
    let mut row = vec![0u8; row_len];
    for x in 0..width as usize {
        row[1 + x * 3] = (x & 0xFF) as u8;
        row[1 + x * 3 + 1] = ((x * 3) & 0xFF) as u8;
        row[1 + x * 3 + 2] = 0x90;
    }

    let mut adler_a: u32 = 1;
    let mut adler_b: u32 = 0;
    let mut zlib_buf: Vec<u8> = Vec::with_capacity(1024 * 1024 + 65536);
    zlib_buf.push(0x78);
    zlib_buf.push(0x01);

    let mut block_buf: Vec<u8> = Vec::with_capacity(65535);
    let total_raw_bytes = (row_len as u64) * (height as u64);
    let mut emitted_raw: u64 = 0;

    let flush_stored_block = |zlib_buf: &mut Vec<u8>, block: &mut Vec<u8>, is_final: bool| {
        let len = block.len() as u16;
        let nlen = !len;
        zlib_buf.push(if is_final { 0x01 } else { 0x00 });
        zlib_buf.extend_from_slice(&len.to_le_bytes());
        zlib_buf.extend_from_slice(&nlen.to_le_bytes());
        zlib_buf.extend_from_slice(block);
        block.clear();
    };

    for y in 0..height {
        row[3] = (y & 0xFF) as u8;
        for &b in &row {
            adler_a = (adler_a + u32::from(b)) % 65521;
            adler_b = (adler_b + adler_a) % 65521;
        }
        let mut slice = &row[..];
        while !slice.is_empty() {
            let take = (65535 - block_buf.len()).min(slice.len());
            block_buf.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
            emitted_raw += take as u64;
            if block_buf.len() == 65535 {
                let is_final = emitted_raw == total_raw_bytes;
                flush_stored_block(&mut zlib_buf, &mut block_buf, is_final);
                if zlib_buf.len() >= 1024 * 1024 {
                    write_png_chunk(&mut file, b"IDAT", &zlib_buf)?;
                    zlib_buf.clear();
                }
            }
        }
    }
    if !block_buf.is_empty() {
        flush_stored_block(&mut zlib_buf, &mut block_buf, true);
    }
    let adler32 = (adler_b << 16) | adler_a;
    zlib_buf.extend_from_slice(&adler32.to_be_bytes());
    write_png_chunk(&mut file, b"IDAT", &zlib_buf)?;
    write_png_chunk(&mut file, b"IEND", &[])?;
    file.flush()?;
    Ok(fs::metadata(path)?.len())
}

/// Inserts a local managed `Images` or `Files` paste directly under `AppModule`'s storage layout.
fn insert_managed_local_file_paste(
    desktop: &TestDesktop,
    is_image: bool,
    paste_uuid: &str,
    source_entries: Vec<(&str, PathBuf)>,
) -> PasteData {
    let paths = desktop.app.user_data_path_provider();
    let file_type = if is_image {
        AppFileType::Image
    } else {
        AppFileType::File
    };
    let paste_type = if is_image {
        PasteType::IMAGE
    } else {
        PasteType::FILE
    };
    let slot_id = desktop.next_src_id.fetch_add(1, Ordering::SeqCst);
    let create_time = crosspaste_core::time::now_epoch_millis();
    let coord = PasteCoordinate {
        app_instance_id: desktop.id.clone(),
        create_time,
        id: slot_id,
    };

    let mut rel_paths = Vec::new();
    let mut tree_map = IndexMap::new();
    let managed_root = paths.resolve(file_type);
    for (entry_name, src_path) in source_entries {
        let rel = create_paste_relative_path(&coord, entry_name);
        let dst = managed_root.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        if src_path.is_dir() {
            copy_dir_recursive_for_test(&src_path, &dst).unwrap();
        } else {
            fs::rename(&src_path, &dst)
                .or_else(|_| fs::copy(&src_path, &dst).map(|_| ()))
                .unwrap();
        }
        let info = get_file_info_tree(&dst).unwrap();
        tree_map.insert(entry_name.to_owned(), info);
        rel_paths.push(rel);
    }

    let files_item = create::files(
        vec![if is_image {
            "public.png".into()
        } else {
            "public.file-url".into()
        }],
        None,
        rel_paths,
        tree_map,
        None,
    );
    let total_size = files_item.size;
    let hash = files_item.hash.clone();
    let appear = if is_image {
        PasteItem::Images(files_item)
    } else {
        PasteItem::Files(files_item)
    };
    let collection = PasteCollection {
        paste_items: vec![appear.clone()],
    };
    let paste = PasteData {
        app_instance_id: desktop.id.clone(),
        remote: false,
        paste_type: paste_type.code,
        source: Some("Finder".into()),
        size: total_size,
        hash,
        paste_appear_item: Some(appear),
        paste_collection: collection,
        paste_uuid: paste_uuid.to_owned(),
        ..PasteData::default()
    };
    let row_id = desktop
        .app
        .paste_dao()
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();
    desktop
        .app
        .paste_dao()
        .get_loaded_paste_data(row_id)
        .unwrap()
        .unwrap()
}

fn copy_dir_recursive_for_test(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let link_target = fs::read_link(&path)?;
                std::os::unix::fs::symlink(link_target, target)?;
            }
        } else if meta.is_dir() {
            copy_dir_recursive_for_test(&path, &target)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn sha256_file_hex(path: &Path) -> String {
    let mut file = File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = io::Read::read(&mut file, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ============================================================================
// 1. 20 MB original image instant thumbnail + on-demand & auto original fetch
// ============================================================================

#[tokio::test]
async fn e2e_20mb_image_progressive_thumbnail_and_on_demand_original_download() {
    let server = MockStageBServer::start().await;
    let mut desktop_a = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |cfg| {
        cfg.sync.auto_download_cloud_original_image = false;
    })
    .await;

    desktop_a.sign_in(&server.state.email).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_a.wait_ws_connected().await;
    desktop_b.wait_ws_connected().await;
    desktop_a.wait_sees_device(&desktop_b.id).await;
    desktop_b.wait_sees_device(&desktop_a.id).await;

    // Create a real ~21.3 MiB valid RGB PNG (2400 x 2950).
    let tmp = tempfile::tempdir().unwrap();
    let raw_png = tmp.path().join("photo_20mb.png");
    let png_bytes_len = write_uncompressed_rgb_png(&raw_png, 2400, 2950).unwrap();
    assert!(
        png_bytes_len > 20 * 1024 * 1024 && png_bytes_len < 25 * 1024 * 1024,
        "test image should be between 20 MiB and 25 MiB, got {png_bytes_len}"
    );
    let expected_sha = sha256_file_hex(&raw_png);

    let uuid_on_demand = "uuid-e2e-20mb-image-on-demand";
    let paste_a = insert_managed_local_file_paste(
        &desktop_a,
        true,
        uuid_on_demand,
        vec![("photo_20mb.png", raw_png)],
    );

    desktop_a
        .app
        .send_file_paste(paste_a.id, &desktop_b.id)
        .await
        .expect("cloud file send should enqueue");

    wait_until(
        "Desktop B persists thumbnail preview",
        Duration::from_secs(20),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_on_demand)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 1);
    assert!(
        !server.state.r2_saw_auth_header.load(Ordering::SeqCst),
        "R2 presigned traffic must never leak CrossPaste Authorization header"
    );
    assert_eq!(
        server.state.downloads_api_calls.load(Ordering::SeqCst),
        0,
        "thumbnail preview must render immediately with ZERO /downloads calls"
    );
    assert_eq!(
        server.state.r2_get_calls.load(Ordering::SeqCst),
        0,
        "thumbnail preview must render immediately with ZERO R2 GET calls"
    );

    let thumb_row = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_on_demand)
        .unwrap()
        .unwrap();
    assert!(
        thumb_row.is_cloud_original_pending(),
        "preview row must be flagged cloudOriginalPending=true"
    );
    let thumb_paths = get_file_paths(
        thumb_row.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(thumb_paths.len(), 1);
    let thumb_path = &thumb_paths[0];
    assert!(thumb_path.is_file(), "thumbnail file must exist on disk");
    let thumb_name = thumb_path.file_name().unwrap().to_str().unwrap();
    assert!(
        is_cloud_thumb_file_name(thumb_name),
        "thumbnail file should use .cloud_thumb.* naming, got {thumb_name}"
    );
    let thumb_len = fs::metadata(thumb_path).unwrap().len();
    assert!(
        thumb_len > 0 && thumb_len <= 40 * 1024,
        "inline thumbnail must be <= 40 KiB, got {thumb_len}"
    );

    // On-demand original download replaces thumbnail in place and preserves row ID.
    let upgraded = desktop_b
        .app
        .ensure_cloud_original_image_loaded(thumb_row.id)
        .await
        .unwrap()
        .expect("on-demand original image download must succeed");
    assert_eq!(
        upgraded.id, thumb_row.id,
        "in-place upgrade must preserve row ID"
    );
    assert!(
        !upgraded.is_cloud_original_pending(),
        "cloudOriginalPending must be cleared after original download"
    );
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 1);

    let full_paths = get_file_paths(
        upgraded.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(full_paths.len(), 1);
    assert_eq!(
        full_paths[0].file_name().unwrap().to_str().unwrap(),
        "photo_20mb.png"
    );
    assert_eq!(
        sha256_file_hex(&full_paths[0]),
        expected_sha,
        "downloaded 20 MB original must match sender SHA-256 byte for byte"
    );
    assert!(
        !thumb_path.exists(),
        "temporary .cloud_thumb.* preview file must be deleted after original upgrade"
    );
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_on_demand)
            .unwrap()
            .is_none(),
        "pending fallback must be cleared after original image upgrade"
    );

    // Part 2: Enable `auto_download_cloud_original_image = true` -> auto-fetches original.
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.auto_download_cloud_original_image = true)
        .unwrap();
    let auto_png = tmp.path().join("auto_photo.png");
    write_uncompressed_rgb_png(&auto_png, 800, 600).unwrap();
    let auto_sha = sha256_file_hex(&auto_png);
    let uuid_auto = "uuid-e2e-image-auto-upgrade";
    let paste_auto = insert_managed_local_file_paste(
        &desktop_a,
        true,
        uuid_auto,
        vec![("auto_photo.png", auto_png)],
    );
    desktop_a
        .app
        .send_file_paste(paste_auto.id, &desktop_b.id)
        .await
        .unwrap();

    wait_until(
        "Desktop B auto-upgrades image to full original",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_auto)
                .unwrap()
                .is_some_and(|p| !p.is_cloud_original_pending())
        },
    )
    .await;
    let auto_row = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_auto)
        .unwrap()
        .unwrap();
    let auto_paths = get_file_paths(
        auto_row.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(sha256_file_hex(&auto_paths[0]), auto_sha);

    // Part 3: Deleting a cloudOriginalPending preview while cloud sync is OFF, then re-enabling
    // cloud sync MUST NOT resurrect the deleted image from CloudPendingFallbackEntity.
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.auto_download_cloud_original_image = false)
        .unwrap();
    let del_png = tmp.path().join("delete_while_off.png");
    write_uncompressed_rgb_png(&del_png, 640, 480).unwrap();
    let uuid_del_preview = "uuid-e2e-image-delete-while-cloud-off";
    let paste_del = insert_managed_local_file_paste(
        &desktop_a,
        true,
        uuid_del_preview,
        vec![("delete_while_off.png", del_png)],
    );
    desktop_a
        .app
        .send_file_paste(paste_del.id, &desktop_b.id)
        .await
        .unwrap();
    wait_until(
        "Desktop B persists preview before toggle off",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_del_preview)
                .unwrap()
                .is_some_and(|p| p.is_cloud_original_pending())
        },
    )
    .await;
    let preview_to_delete = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_del_preview)
        .unwrap()
        .unwrap();

    // Disable cloud sync -> delete the preview locally -> re-enable cloud sync!
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.enable_cloud_sync = false)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    desktop_b
        .app
        .paste_service()
        .delete_paste(preview_to_delete.id)
        .unwrap();
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_del_preview)
            .unwrap()
            .is_none(),
        "deleting a thumbnail preview locally must clear its CloudPendingFallbackEntity"
    );
    server.state.reset_counters();
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.enable_cloud_sync = true)
        .unwrap();
    desktop_b.wait_ws_connected().await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 0);
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_no_delete_paste_data_by_uuid(uuid_del_preview)
            .unwrap()
            .is_none(),
        "re-enabling cloud sync must never resurrect a locally deleted preview image"
    );

    // Part 4: Disabling allowReceive AFTER accepting a thumbnail preview must skip background
    // auto-upgrade with zero R2 traffic while PRESERVING CloudPendingFallbackEntity so an explicit
    // user-initiated original fetch still succeeds!
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.auto_download_cloud_original_image = false)
        .unwrap();
    let keep_png = tmp.path().join("keep_fallback_after_disallow.png");
    write_uncompressed_rgb_png(&keep_png, 640, 480).unwrap();
    let keep_sha = sha256_file_hex(&keep_png);
    let uuid_keep_fb = "uuid-e2e-image-keep-fallback-when-receive-disabled";
    let paste_keep = insert_managed_local_file_paste(
        &desktop_a,
        true,
        uuid_keep_fb,
        vec![("keep_fallback.png", keep_png)],
    );
    desktop_a
        .app
        .send_file_paste(paste_keep.id, &desktop_b.id)
        .await
        .unwrap();
    wait_until(
        "Desktop B accepts thumbnail preview before disabling allowReceive",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_keep_fb)
                .unwrap()
                .is_some_and(|p| p.is_cloud_original_pending())
        },
    )
    .await;

    desktop_b
        .app
        .cloud_sync_store()
        .account_devices()
        .update_allow_receive(
            &server.state.account_id,
            &desktop_a.id,
            false,
            1_700_000_000,
        )
        .unwrap();
    if let Some(mut info) = desktop_b
        .app
        .sync_runtime_info_dao()
        .get_sync_runtime_info(&desktop_a.id)
        .unwrap()
    {
        info.allow_receive = false;
        desktop_b
            .app
            .sync_runtime_info_dao()
            .update_allow_receive(&info)
            .unwrap();
    }

    // Enable auto-download and trigger startup-style fallback recovery via cloud sync toggle.
    server.state.reset_counters();
    desktop_b
        .app
        .config_manager()
        .update(|cfg| {
            cfg.sync.auto_download_cloud_original_image = true;
            cfg.sync.enable_cloud_sync = false;
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.enable_cloud_sync = true)
        .unwrap();
    desktop_b.wait_ws_connected().await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(
        server.state.downloads_api_calls.load(Ordering::SeqCst),
        0,
        "background auto-upgrade must skip POST /downloads when allowReceive=false"
    );
    assert_eq!(
        server.state.r2_get_calls.load(Ordering::SeqCst),
        0,
        "background auto-upgrade must not fetch R2 bytes when allowReceive=false"
    );
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_keep_fb)
            .unwrap()
            .is_some(),
        "already-accepted thumbnail preview fallback MUST be preserved when allowReceive=false skips background upgrade"
    );

    // Explicit user-initiated request MUST still succeed using the preserved fallback!
    let preview_row_keep = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_keep_fb)
        .unwrap()
        .unwrap();
    let upgraded_keep = desktop_b
        .app
        .cloud_sync_coordinator()
        .ensure_original_image_loaded(&preview_row_keep)
        .await
        .expect("explicit user original request must succeed with preserved fallback");
    assert!(!upgraded_keep.is_cloud_original_pending());
    let upgraded_keep_paths = get_file_paths(
        upgraded_keep.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(sha256_file_hex(&upgraded_keep_paths[0]), keep_sha);

    desktop_a.app.shutdown().await;
    desktop_b.app.shutdown().await;
}

// ============================================================================
// 2. Near-100 MiB streaming AEAD + dropped-PUT idempotent retry + 206 resume
//    and exact 100 MiB ciphertext quota rejection
// ============================================================================

#[tokio::test]
async fn e2e_100mb_large_file_streaming_aead_with_range_resume_no_oom() {
    let server = MockStageBServer::start().await;
    let mut desktop_a = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;

    desktop_a.sign_in(&server.state.email).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_a.wait_ws_connected().await;
    desktop_b.wait_ws_connected().await;
    desktop_a.wait_sees_device(&desktop_b.id).await;
    desktop_b.wait_sees_device(&desktop_a.id).await;

    // Stream-generate a 99 MiB file (25 chunks: 24 x 4 MiB + 3 MiB) whose full AEAD ciphertext +
    // manifest stays under Stage B's 104_857_600-byte total ciphertext ceiling.
    let tmp = tempfile::tempdir().unwrap();
    let big_file = tmp.path().join("dataset_99mb.bin");
    let total_size: usize = 99 * 1024 * 1024;
    let mut hasher = Sha256::new();
    {
        let mut out = io::BufWriter::new(File::create(&big_file).unwrap());
        let mut chunk = vec![0u8; 64 * 1024];
        let mut remaining = total_size;
        let mut block_idx: u32 = 0;
        while remaining > 0 {
            let take = remaining.min(chunk.len());
            for (i, b) in chunk[..take].iter_mut().enumerate() {
                *b = ((block_idx as usize + i * 31) & 0xFF) as u8;
            }
            hasher.update(&chunk[..take]);
            out.write_all(&chunk[..take]).unwrap();
            remaining -= take;
            block_idx = block_idx.wrapping_add(1);
        }
        out.flush().unwrap();
    }
    let expected_sha: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    // Fault injection #1: first PUT persists pending row on server then drops response (503),
    // proving CloudOutbox replays byte-exact persisted manifest matching `putMatchesExisting`!
    server
        .state
        .drop_response_after_persisting_next_put
        .store(true, Ordering::SeqCst);

    // Fault injection #2: mid-stream R2 GET truncation at 10 MiB (after 2 complete 4 MiB chunks +
    // mid 3rd chunk) proving chunk-aligned HTTP 206 Partial Content Range resume!
    server
        .state
        .truncate_next_get_at_bytes
        .store(10 * 1024 * 1024, Ordering::SeqCst);

    let uuid_big = "uuid-e2e-99mb-streaming-file";
    let paste_a = insert_managed_local_file_paste(
        &desktop_a,
        false,
        uuid_big,
        vec![("dataset_99mb.bin", big_file)],
    );

    desktop_a
        .app
        .send_file_paste(paste_a.id, &desktop_b.id)
        .await
        .expect("99 MiB file send should enqueue");

    wait_until(
        "Desktop B finishes streaming 99 MiB download with idempotent PUT retry + Range resume",
        Duration::from_secs(60),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_big)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert!(
        server.state.put_item_calls.load(Ordering::SeqCst) >= 2,
        "dropped first PUT response must trigger a byte-exact idempotent PUT retry"
    );
    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 1);
    assert!(
        server.state.r2_range_206_calls.load(Ordering::SeqCst) >= 1,
        "truncated download must resume via HTTP 206 Partial Content Range request"
    );
    assert!(
        server.state.r2_get_calls.load(Ordering::SeqCst) >= 2,
        "initial truncated GET + 206 Range resume GET must both occur"
    );

    let landed = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_big)
        .unwrap()
        .unwrap();
    let landed_paths = get_file_paths(
        landed.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(landed_paths.len(), 1);
    let rel_path = match landed.paste_appear_item.as_ref().unwrap() {
        PasteItem::Files(f) => f.relative_path_list[0].clone(),
        other => panic!("expected Files item, got {other:?}"),
    };
    assert!(
        rel_path.starts_with(&format!("{}/", desktop_a.id))
            && rel_path.ends_with(&format!("/{}/dataset_99mb.bin", landed.id)),
        "99 MiB file relative path must match <appInstanceId>/<date>/<id>/<name>, got {rel_path}"
    );
    let files_root = desktop_b
        .app
        .user_data_path_provider()
        .resolve(AppFileType::File);
    assert!(
        landed_paths[0].starts_with(&files_root),
        "99 MiB file must land under managed files/ layout, got {}",
        landed_paths[0].display()
    );
    assert_eq!(
        fs::metadata(&landed_paths[0]).unwrap().len() as usize,
        total_size
    );
    assert_eq!(
        sha256_file_hex(&landed_paths[0]),
        expected_sha,
        "99 MiB decrypted file SHA-256 must match original"
    );

    // Also verify exact 100 MiB plaintext (whose AEAD ciphertext + manifest exceeds Stage B's
    // 104_857_600-byte total ciphertext limit) is rejected BEFORE PUT with FileTooLarge notice.
    let mut notice_rx_a = desktop_a.app.cloud_transfer_state().subscribe_notices();
    let exact_100mb = tmp.path().join("exact_100mb.bin");
    File::create(&exact_100mb)
        .unwrap()
        .set_len(100 * 1024 * 1024)
        .unwrap();
    let uuid_exact_100 = "uuid-e2e-exact-100mb-cipher-over-limit";
    let paste_100 = insert_managed_local_file_paste(
        &desktop_a,
        false,
        uuid_exact_100,
        vec![("exact_100mb.bin", exact_100mb)],
    );
    server.state.reset_counters();
    desktop_a
        .app
        .send_file_paste(paste_100.id, &desktop_b.id)
        .await
        .unwrap();
    let cipher_notice = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(n) = notice_rx_a.recv().await
                && n.paste_uuid() == uuid_exact_100
            {
                return n;
            }
        }
    })
    .await
    .expect("exact 100 MiB file whose ciphertext exceeds maxItemBytes must emit FileTooLarge");
    assert!(matches!(
        cipher_notice,
        CloudSyncNotice::FileTooLarge { .. }
    ));
    assert_eq!(
        server.state.put_item_calls.load(Ordering::SeqCst),
        0,
        "ciphertext quota guard must reject before issuing PUT"
    );
    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 0);

    let cloud_dl_dir = desktop_b
        .app
        .user_data_path_provider()
        .resolve(AppFileType::Temp)
        .join("cloud_dl");
    if cloud_dl_dir.exists() {
        assert!(
            fs::read_dir(&cloud_dl_dir).unwrap().next().is_none(),
            "cloud_dl temp dir must have no leftover staging files"
        );
    }

    desktop_a.app.shutdown().await;
    desktop_b.app.shutdown().await;
}

// ============================================================================
// 3. Already-LOADED dual-path arrival skips R2 download (0 /downloads, 0 GET)
// ============================================================================

#[tokio::test]
async fn e2e_already_loaded_dual_path_arrival_skips_r2_download() {
    let server = MockStageBServer::start().await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_b.wait_ws_connected().await;

    let dup_uuid = "uuid-e2e-already-loaded-dual-path";
    let tmp = tempfile::tempdir().unwrap();
    let existing_file = tmp.path().join("lan_delivered.bin");
    fs::write(&existing_file, b"delivered-fast-over-lan").unwrap();

    let file_info = get_file_info_tree(&existing_file).unwrap();
    let items = create::files(
        vec!["public.file-url".into()],
        None,
        vec!["files/peer-lan/2026-12-28/1/lan_delivered.bin".into()],
        IndexMap::from([("lan_delivered.bin".to_owned(), file_info)]),
        None,
    );
    let existing_id = desktop_b
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: "peer-lan".to_owned(),
                remote: true,
                paste_type: PasteType::FILE.code,
                source: Some("Finder".into()),
                size: items.size,
                hash: items.hash.clone(),
                paste_appear_item: Some(PasteItem::Files(items.clone())),
                paste_uuid: dup_uuid.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    let plain_path = tmp.path().join("cloud_dup.bin");
    fs::write(&plain_path, b"cloud-duplicate-copy").unwrap();
    let (plain_sha, plain_size) =
        compute_sha256_hex_and_size(&mut File::open(&plain_path).unwrap()).unwrap();
    let cipher_path = tmp.path().join("cloud_dup.enc");
    let _enc_res = encrypt_blob_v2(
        &server.state.content_key,
        &server.state.account_id,
        dup_uuid,
        0,
        &mut File::open(&plain_path).unwrap(),
        &mut File::create(&cipher_path).unwrap(),
        DEFAULT_CHUNK_SIZE_BYTES,
        None,
    )
    .unwrap();
    let payload = CloudItemPayloadV1 {
        schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
        paste_uuid: dup_uuid.to_owned(),
        paste_type: PasteType::FILE.code,
        source: Some("Finder".into()),
        size: plain_size as i64,
        hash: items.hash.clone(),
        origin_create_time: 1_700_000_000_000,
        target_scope: Some(CloudTargetScope::All),
        appear_item: Some(PasteItem::Files(items)),
        collection: PasteCollection::default(),
        thumbnail_base64: None,
        blobs: vec![CloudBlobDescriptor {
            idx: 0,
            kind: CloudBlobKind::File,
            file_name: "lan_delivered.bin".to_owned(),
            relative_path: Some("lan_delivered.bin".to_owned()),
            mime_type: None,
            size: plain_size as i64,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            sha256: plain_sha,
        }],
        content_revision: None,
    };
    server.state.reset_counters();
    let seq = server.state.inject_ready_item_with_blobs(
        "dev-other",
        "peer-lan",
        "file",
        &payload,
        vec![(0, cipher_path)],
    );

    wait_until(
        "CloudListener advances lastSeq",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= seq)
        },
    )
    .await;

    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(
        server.state.downloads_api_calls.load(Ordering::SeqCst),
        0,
        "already LOADED pasteUuid must skip POST /v1/items/{{id}}/downloads completely"
    );
    assert_eq!(
        server.state.r2_get_calls.load(Ordering::SeqCst),
        0,
        "already LOADED pasteUuid must skip R2 GET completely"
    );
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, dup_uuid)
            .unwrap()
            .is_none(),
        "no pending fallback should be stored for already LOADED pasteUuid"
    );
    assert_eq!(
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(dup_uuid)
            .unwrap()
            .unwrap()
            .id,
        existing_id
    );

    // Also verify a sender with `allowReceive = false` skips R2 download BEFORE calling /downloads
    // or downloading any byte, leaving zero temp files in `cloud_dl/`.
    register_lan_peer_in_db(&desktop_b, "peer-blocked");
    let mut blocked_info = desktop_b
        .app
        .sync_runtime_info_dao()
        .get_sync_runtime_info("peer-blocked")
        .unwrap()
        .unwrap();
    blocked_info.allow_receive = false;
    desktop_b
        .app
        .sync_runtime_info_dao()
        .update_allow_receive(&blocked_info)
        .unwrap();

    let blocked_uuid = "uuid-e2e-blocked-peer-skip-r2";
    let blocked_cipher = tmp.path().join("blocked.enc");
    let _ = encrypt_blob_v2(
        &server.state.content_key,
        &server.state.account_id,
        blocked_uuid,
        0,
        &mut File::open(&plain_path).unwrap(),
        &mut File::create(&blocked_cipher).unwrap(),
        DEFAULT_CHUNK_SIZE_BYTES,
        None,
    )
    .unwrap();
    let blocked_payload = CloudItemPayloadV1 {
        paste_uuid: blocked_uuid.to_owned(),
        ..payload
    };
    server.state.reset_counters();
    let blocked_seq = server.state.inject_ready_item_with_blobs(
        "dev-blocked",
        "peer-blocked",
        "file",
        &blocked_payload,
        vec![(0, blocked_cipher)],
    );
    wait_until(
        "blocked peer seq processed",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= blocked_seq)
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.state.downloads_api_calls.load(Ordering::SeqCst),
        0,
        "allowReceive=false peer must skip /downloads before any R2 download"
    );
    assert_eq!(
        server.state.r2_get_calls.load(Ordering::SeqCst),
        0,
        "allowReceive=false peer must skip R2 GET completely"
    );
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, blocked_uuid)
            .unwrap()
            .is_none(),
        "allowReceive=false fallback must be cleaned up"
    );

    desktop_b.app.shutdown().await;
}

// ============================================================================
// 4. LAN LOADING failure & startup recovery seamless cloud takeover + LAN win
// ============================================================================

fn register_lan_peer_in_db(desktop: &TestDesktop, peer_app_id: &str) {
    let sync_info = SyncInfo {
        app_info: AppInfo {
            app_instance_id: peer_app_id.to_owned(),
            app_version: "3.0.0".into(),
            app_revision: "100".into(),
            user_name: "peer-user".into(),
            pairing_version: Some(3),
            max_transport_version: Some(4),
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{peer_app_id}"),
            device_name: "Peer Mac".to_owned(),
            platform: Platform::named(Platform::MACOS),
            host_info_list: vec![HostInfo {
                network_prefix_length: 8,
                host_address: "127.0.0.1".to_owned(),
                last_seen: 0,
            }],
            port: 12345,
        },
    };
    let connect = ConnectInfo {
        network_prefix_length: 8,
        host_address: "127.0.0.1".to_owned(),
    };
    desktop
        .app
        .sync_runtime_info_dao()
        .insert_or_update_sync_info(&sync_info, Some(&connect))
        .unwrap();
}

#[tokio::test]
async fn e2e_lan_loading_failure_and_startup_recovery_seamless_cloud_takeover() {
    let server = MockStageBServer::start().await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_b.wait_ws_connected().await;

    let lan_peer_id = "peer-lan-sender";
    register_lan_peer_in_db(&desktop_b, lan_peer_id);

    let tmp = tempfile::tempdir().unwrap();

    let prepare_dual_channel_file = |uuid: &str, remote_id: i64, name: &str, data: &[u8]| {
        let plain_path = tmp.path().join(format!("{uuid}_{name}"));
        fs::write(&plain_path, data).unwrap();
        let (plain_sha, plain_size) =
            compute_sha256_hex_and_size(&mut File::open(&plain_path).unwrap()).unwrap();
        let file_info = get_file_info_tree(&plain_path).unwrap();
        let items = create::files(
            vec!["public.file-url".into()],
            None,
            vec![name.to_owned()],
            IndexMap::from([(name.to_owned(), file_info)]),
            None,
        );
        let lan_paste = PasteData {
            id: remote_id,
            app_instance_id: lan_peer_id.to_owned(),
            remote: true,
            paste_type: PasteType::FILE.code,
            source: Some("Finder".into()),
            size: items.size,
            hash: items.hash.clone(),
            paste_appear_item: Some(PasteItem::Files(items.clone())),
            paste_uuid: uuid.to_owned(),
            ..PasteData::default()
        };
        let cipher_path = tmp.path().join(format!("{uuid}.enc"));
        let _enc_res = encrypt_blob_v2(
            &server.state.content_key,
            &server.state.account_id,
            uuid,
            0,
            &mut File::open(&plain_path).unwrap(),
            &mut File::create(&cipher_path).unwrap(),
            DEFAULT_CHUNK_SIZE_BYTES,
            None,
        )
        .unwrap();
        let payload = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: uuid.to_owned(),
            paste_type: PasteType::FILE.code,
            source: Some("Finder".into()),
            size: plain_size as i64,
            hash: items.hash.clone(),
            origin_create_time: 1_700_000_001_000,
            target_scope: Some(CloudTargetScope::All),
            appear_item: Some(PasteItem::Files(items)),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: vec![CloudBlobDescriptor {
                idx: 0,
                kind: CloudBlobKind::File,
                file_name: name.to_owned(),
                relative_path: Some(name.to_owned()),
                mime_type: None,
                size: plain_size as i64,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
                sha256: plain_sha,
            }],
            content_revision: None,
        };
        (lan_paste, payload, cipher_path)
    };

    // ---- Subcase A: LAN LOADING fails / interrupted cleanup -> seamless R2 takeover ----
    let uuid_fail = "uuid-e2e-lan-loading-fail-takeover";
    let data_fail = b"recovered-seamlessly-from-r2-after-lan-failure";
    let (lan_paste_fail, payload_fail, cipher_fail) =
        prepare_dual_channel_file(uuid_fail, 101, "takeover.txt", data_fail);

    let prep_fail = desktop_b
        .app
        .push_sessions()
        .prepare(lan_paste_fail)
        .expect("LAN push prepare should create LOADING row");
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_loading_paste_data(prep_fail.paste_id)
            .unwrap()
            .is_some()
    );

    server.state.reset_counters();
    let seq_fail = server.state.inject_ready_item_with_blobs(
        "dev-other",
        lan_peer_id,
        "file",
        &payload_fail,
        vec![(0, cipher_fail)],
    );
    wait_until(
        "pending fallback persisted for LOADING row",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= seq_fail)
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 0);
    let fb = desktop_b
        .app
        .cloud_sync_store()
        .pending_fallbacks()
        .get(&server.state.account_id, uuid_fail)
        .unwrap()
        .expect("CloudPendingFallbackEntity must exist while LAN is LOADING");
    assert_eq!(fb.local_paste_id, Some(prep_fail.paste_id));

    desktop_b.app.push_sessions().recover_interrupted().unwrap();

    wait_until(
        "cloud takeover commits LOADED paste",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_fail)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 1);
    let taken_over = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_fail)
        .unwrap()
        .unwrap();
    let taken_paths = get_file_paths(
        taken_over.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(fs::read(&taken_paths[0]).unwrap(), data_fail);
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_fail)
            .unwrap()
            .is_none(),
        "pending fallback must be deleted after cloud takeover succeeds"
    );

    // ---- Subcase B: Tombstoned LAN LOADING failure MUST NOT trigger R2 takeover ----
    let uuid_tomb = "uuid-e2e-lan-tombstoned-no-takeover";
    let (lan_paste_tomb, payload_tomb, cipher_tomb) =
        prepare_dual_channel_file(uuid_tomb, 102, "deleted.txt", b"must-not-resurrect");
    let _prep_tomb = desktop_b
        .app
        .push_sessions()
        .prepare(lan_paste_tomb)
        .unwrap();

    server.state.reset_counters();
    let seq_tomb = server.state.inject_ready_item_with_blobs(
        "dev-other",
        lan_peer_id,
        "file",
        &payload_tomb,
        vec![(0, cipher_tomb)],
    );
    wait_until(
        "fallback persisted before tombstone",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= seq_tomb)
        },
    )
    .await;
    desktop_b
        .app
        .cloud_sync_store()
        .tombstones()
        .upsert(
            &server.state.account_id,
            uuid_tomb,
            crosspaste_core::time::now_epoch_millis(),
        )
        .unwrap();

    desktop_b.app.push_sessions().recover_interrupted().unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        server.state.downloads_api_calls.load(Ordering::SeqCst),
        0,
        "tombstoned fallback must NOT call /downloads"
    );
    assert_eq!(
        server.state.r2_get_calls.load(Ordering::SeqCst),
        0,
        "tombstoned fallback must NOT download from R2"
    );
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_no_delete_paste_data_by_uuid(uuid_tomb)
            .unwrap()
            .is_none()
    );

    // ---- Subcase C: LAN succeeds LOADED -> atomically cancels & cleans pending fallback ----
    let uuid_lan_wins = "uuid-e2e-lan-wins-clears-fallback";
    let data_lan = b"lan-won-cleanly";
    let (lan_paste_win, payload_win, cipher_win) =
        prepare_dual_channel_file(uuid_lan_wins, 103, "lan_win.txt", data_lan);
    let prep_win = desktop_b
        .app
        .push_sessions()
        .prepare(lan_paste_win)
        .unwrap();

    server.state.reset_counters();
    let seq_win = server.state.inject_ready_item_with_blobs(
        "dev-other",
        lan_peer_id,
        "file",
        &payload_win,
        vec![(0, cipher_win)],
    );
    wait_until(
        "fallback persisted while LAN active",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= seq_win)
        },
    )
    .await;
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_lan_wins)
            .unwrap()
            .is_some()
    );

    desktop_b
        .app
        .push_sessions()
        .upload_chunk(
            prep_win.paste_id,
            lan_peer_id,
            &prep_win.session_token,
            0,
            data_lan,
        )
        .unwrap();

    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_lan_wins)
            .unwrap()
            .is_none(),
        "successful LAN LOADED commit must atomically delete pending cloud fallback"
    );
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 0);

    desktop_b.app.shutdown().await;
}

// ============================================================================
// 5. Folder single-package archive + malicious ZIP / symlink rejection
// ============================================================================

#[tokio::test]
async fn e2e_folder_single_package_archive_and_malicious_zip_symlink_rejection() {
    let server = MockStageBServer::start().await;
    let mut desktop_a = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;

    desktop_a.sign_in(&server.state.email).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_a.wait_ws_connected().await;
    desktop_b.wait_ws_connected().await;
    desktop_a.wait_sees_device(&desktop_b.id).await;
    desktop_b.wait_sees_device(&desktop_a.id).await;

    let tmp = tempfile::tempdir().unwrap();

    // ---- Subcase A: Valid folder with OS junk -> 1 single R2 PUT + clean extract ----
    let project_dir = tmp.path().join("project_bundle");
    fs::create_dir_all(project_dir.join("nested")).unwrap();
    fs::create_dir_all(project_dir.join("__MACOSX")).unwrap();
    fs::write(project_dir.join("readme.txt"), b"hello folder sync").unwrap();
    fs::write(project_dir.join("nested/data.bin"), b"nested-payload-12345").unwrap();
    fs::write(project_dir.join(".DS_Store"), b"finder-junk").unwrap();
    fs::write(project_dir.join("Thumbs.db"), b"windows-junk").unwrap();
    fs::write(project_dir.join("__MACOSX/._readme.txt"), b"apple-double").unwrap();

    let uuid_folder = "uuid-e2e-folder-single-put";
    let folder_paste = insert_managed_local_file_paste(
        &desktop_a,
        false,
        uuid_folder,
        vec![("project_bundle", project_dir)],
    );

    server.state.reset_counters();
    desktop_a
        .app
        .send_file_paste(folder_paste.id, &desktop_b.id)
        .await
        .expect("valid folder send should enqueue");

    wait_until(
        "Desktop B extracts folder archive",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_folder)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert_eq!(
        server.state.r2_put_calls.load(Ordering::SeqCst),
        1,
        "folder archive MUST produce exactly ONE R2 PUT"
    );
    let landed_folder = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_folder)
        .unwrap()
        .unwrap();
    let landed_paths = get_file_paths(
        landed_folder.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(landed_paths.len(), 1);
    let root = &landed_paths[0];
    assert!(root.is_dir());
    assert_eq!(
        fs::read(root.join("readme.txt")).unwrap(),
        b"hello folder sync"
    );
    assert_eq!(
        fs::read(root.join("nested/data.bin")).unwrap(),
        b"nested-payload-12345"
    );
    assert!(
        !root.join(".DS_Store").exists(),
        ".DS_Store must be filtered"
    );
    assert!(
        !root.join("Thumbs.db").exists(),
        "Thumbs.db must be filtered"
    );
    assert!(!root.join("__MACOSX").exists(), "__MACOSX must be filtered");

    // ---- Subcase B: Sender rejects > 200 files & symlink folders with structured notice ----
    let mut notice_rx_a = desktop_a.app.cloud_transfer_state().subscribe_notices();
    let too_many_dir = tmp.path().join("too_many");
    fs::create_dir_all(&too_many_dir).unwrap();
    for i in 0..201 {
        fs::write(too_many_dir.join(format!("f_{i:03}.txt")), b"x").unwrap();
    }
    let uuid_many = "uuid-e2e-folder-201-files";
    let paste_many = insert_managed_local_file_paste(
        &desktop_a,
        false,
        uuid_many,
        vec![("too_many", too_many_dir)],
    );
    server.state.reset_counters();
    desktop_a
        .app
        .send_file_paste(paste_many.id, &desktop_b.id)
        .await
        .unwrap();
    let notice_many = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(notice) = notice_rx_a.recv().await
                && notice.paste_uuid() == uuid_many
            {
                return notice;
            }
        }
    })
    .await
    .expect("must emit FolderLimitExceeded notice for > 200 files");
    assert!(matches!(
        notice_many,
        CloudSyncNotice::FolderLimitExceeded {
            reason: CloudArchiveErrorReason::TooManyFiles,
            ..
        }
    ));
    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 0);

    #[cfg(unix)]
    {
        let outside_secret = tmp.path().join("outside_secret.txt");
        fs::write(&outside_secret, b"do-not-exfiltrate").unwrap();
        let sym_dir = tmp.path().join("symlink_folder");
        fs::create_dir_all(&sym_dir).unwrap();
        std::os::unix::fs::symlink(&outside_secret, sym_dir.join("escape.txt")).unwrap();
        let uuid_sym = "uuid-e2e-folder-symlink";
        let paste_sym = insert_managed_local_file_paste(
            &desktop_a,
            false,
            uuid_sym,
            vec![("symlink_folder", sym_dir)],
        );
        server.state.reset_counters();
        desktop_a
            .app
            .send_file_paste(paste_sym.id, &desktop_b.id)
            .await
            .unwrap();
        let notice_sym = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(notice) = notice_rx_a.recv().await
                    && notice.paste_uuid() == uuid_sym
                {
                    return notice;
                }
            }
        })
        .await
        .expect("must emit FolderLimitExceeded notice for symlink folder");
        assert!(matches!(
            notice_sym,
            CloudSyncNotice::FolderLimitExceeded {
                reason: CloudArchiveErrorReason::SymlinkNotAllowed,
                ..
            }
        ));
        assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 0);
    }

    // ---- Subcase C: Receiver rejects malicious Archive blobs (Zip-Slip, symlink, ZIP bomb) ----
    let inject_malicious_archive = |uuid: &str, zip_path: &Path| {
        let (plain_sha, plain_size) =
            compute_sha256_hex_and_size(&mut File::open(zip_path).unwrap()).unwrap();
        let cipher_path = tmp.path().join(format!("{uuid}.enc"));
        let _enc_res = encrypt_blob_v2(
            &server.state.content_key,
            &server.state.account_id,
            uuid,
            0,
            &mut File::open(zip_path).unwrap(),
            &mut File::create(&cipher_path).unwrap(),
            DEFAULT_CHUNK_SIZE_BYTES,
            None,
        )
        .unwrap();
        let stub_items = create::files(
            vec!["public.file-url".into()],
            None,
            vec!["evil_folder".into()],
            IndexMap::from([(
                "evil_folder".to_owned(),
                FileInfoTree::Dir {
                    tree: IndexMap::new(),
                    size: plain_size as i64,
                    hash: plain_sha.clone(),
                },
            )]),
            None,
        );
        let payload = CloudItemPayloadV1 {
            schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
            paste_uuid: uuid.to_owned(),
            paste_type: PasteType::FILE.code,
            source: Some("Evil".into()),
            size: plain_size as i64,
            hash: plain_sha.clone(),
            origin_create_time: 1_700_000_002_000,
            target_scope: Some(CloudTargetScope::All),
            appear_item: Some(PasteItem::Files(stub_items)),
            collection: PasteCollection::default(),
            thumbnail_base64: None,
            blobs: vec![CloudBlobDescriptor {
                idx: 0,
                kind: CloudBlobKind::Archive,
                file_name: "evil.zip".to_owned(),
                relative_path: Some("evil_folder".to_owned()),
                mime_type: Some("application/zip".to_owned()),
                size: plain_size as i64,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
                sha256: plain_sha,
            }],
            content_revision: None,
        };
        server.state.inject_ready_item_with_blobs(
            "dev-evil",
            "evil-peer",
            "file",
            &payload,
            vec![(0, cipher_path)],
        )
    };

    // 1. Zip-Slip archive (`../escaped.txt`)
    let slip_zip = tmp.path().join("evil_slip.zip");
    {
        let mut zw = ZipWriter::new(File::create(&slip_zip).unwrap());
        zw.start_file("../escaped.txt", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }
    let uuid_slip = "uuid-e2e-evil-zip-slip";
    inject_malicious_archive(uuid_slip, &slip_zip);

    // 2. Unix symlink entry archive
    let sym_zip = tmp.path().join("evil_sym.zip");
    {
        let mut zw = ZipWriter::new(File::create(&sym_zip).unwrap());
        zw.add_symlink(
            "evil_folder/link",
            "/etc/passwd",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zw.finish().unwrap();
    }
    let uuid_zip_sym = "uuid-e2e-evil-zip-symlink";
    inject_malicious_archive(uuid_zip_sym, &sym_zip);

    // 3. ZIP bomb (compressed deflate stream inflating to 105 MiB > 100 MiB cap, ~105 KiB on wire)
    let bomb_zip = tmp.path().join("evil_bomb.zip");
    {
        let mut zw = ZipWriter::new(File::create(&bomb_zip).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("evil_folder/bomb.bin", opts).unwrap();
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..105 {
            zw.write_all(&zeros).unwrap();
        }
        zw.finish().unwrap();
    }
    let uuid_bomb = "uuid-e2e-evil-zip-bomb";
    let last_evil_seq = inject_malicious_archive(uuid_bomb, &bomb_zip);

    wait_until(
        "all 3 malicious archives processed & rejected",
        Duration::from_secs(20),
        || async {
            let state_ok = desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= last_evil_seq);
            let no_fallbacks = [uuid_slip, uuid_zip_sym, uuid_bomb].iter().all(|u| {
                desktop_b
                    .app
                    .cloud_sync_store()
                    .pending_fallbacks()
                    .get(&server.state.account_id, u)
                    .unwrap()
                    .is_none()
            });
            state_ok && no_fallbacks
        },
    )
    .await;

    for evil_uuid in [uuid_slip, uuid_zip_sym, uuid_bomb] {
        assert!(
            desktop_b
                .app
                .paste_dao()
                .get_no_delete_paste_data_by_uuid(evil_uuid)
                .unwrap()
                .is_none(),
            "malicious archive {evil_uuid} must NOT commit any paste row"
        );
    }
    let b_root = desktop_b.app.user_data_path_provider().storage_root();
    assert!(!b_root.join("escaped.txt").exists());
    assert!(!b_root.join("files/escaped.txt").exists());
    assert!(!b_root.parent().unwrap().join("escaped.txt").exists());

    desktop_a.app.shutdown().await;
    desktop_b.app.shutdown().await;
}

// ============================================================================
// 6. 413 quota_exceeded, 402 subscription_required, size limits & >64 KiB text
// ============================================================================

#[tokio::test]
async fn e2e_quota_exceeded_subscription_required_size_limits_and_large_text_payload() {
    let server = MockStageBServer::start().await;
    let mut desktop_a = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;

    desktop_a.sign_in(&server.state.email).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_a.wait_ws_connected().await;
    desktop_b.wait_ws_connected().await;
    desktop_a.wait_sees_device(&desktop_b.id).await;
    desktop_b.wait_sees_device(&desktop_a.id).await;

    let mut notice_rx = desktop_a.app.cloud_transfer_state().subscribe_notices();

    // ---- Subcase A: 413 quota_exceeded structured notice ----
    *server.state.next_put_error.lock().unwrap() = Some(InjectedPutError {
        status: StatusCode::PAYLOAD_TOO_LARGE,
        code: "quota_exceeded".to_owned(),
        message: "Cloud storage quota exceeded".to_owned(),
    });
    let uuid_quota = "uuid-e2e-413-quota";
    let text_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "quota test payload".into(),
        None,
    ));
    let quota_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: text_item.size(),
                hash: text_item.hash().to_owned(),
                paste_appear_item: Some(text_item),
                paste_uuid: uuid_quota.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    server.state.reset_counters();
    desktop_a
        .app
        .send_paste(quota_id, &desktop_b.id)
        .await
        .unwrap();

    let quota_notice = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(n) = notice_rx.recv().await
                && n.paste_uuid() == uuid_quota
            {
                return n;
            }
        }
    })
    .await
    .expect("must emit QuotaExceeded notice on HTTP 413 quota_exceeded");
    assert_eq!(quota_notice.error_code(), "quota_exceeded");
    assert_eq!(quota_notice.i18n_key(), "cloud_quota_exceeded");
    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 0);

    // ---- Subcase B: 402 subscription_required structured notice ----
    *server.state.next_put_error.lock().unwrap() = Some(InjectedPutError {
        status: StatusCode::PAYMENT_REQUIRED,
        code: "subscription_required".to_owned(),
        message: "Active cloud subscription required".to_owned(),
    });
    let uuid_sub = "uuid-e2e-402-sub";
    let text_item_2 = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "subscription test payload".into(),
        None,
    ));
    let sub_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: text_item_2.size(),
                hash: text_item_2.hash().to_owned(),
                paste_appear_item: Some(text_item_2),
                paste_uuid: uuid_sub.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    desktop_a
        .app
        .send_paste(sub_id, &desktop_b.id)
        .await
        .unwrap();

    let sub_notice = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(n) = notice_rx.recv().await
                && n.paste_uuid() == uuid_sub
            {
                return n;
            }
        }
    })
    .await
    .expect("must emit SubscriptionRequired notice on HTTP 402 subscription_required");
    assert_eq!(sub_notice.error_code(), "subscription_required");
    assert_eq!(sub_notice.i18n_key(), "cloud_subscription_required");

    // ---- Subcase C: 2 MiB text / 25 MiB image / 100 MiB file hard-limit structured notices ----
    let coord = desktop_a.app.cloud_sync_coordinator().clone();
    let empty_covered = HashSet::new();
    let empty_disallowed = HashSet::new();

    let over_text = PasteData {
        id: 9001,
        app_instance_id: desktop_a.id.clone(),
        remote: false,
        paste_type: PasteType::TEXT.code,
        size: 2 * 1024 * 1024 + 1,
        paste_uuid: "uuid-limit-text".to_owned(),
        ..PasteData::default()
    };
    assert_eq!(
        coord
            .on_local_sync_planned(
                &over_text,
                &TargetSelection::AllEligible,
                &empty_covered,
                false,
                &empty_disallowed,
            )
            .await,
        CloudEnqueueOutcome::PayloadTooLarge
    );

    let over_img = PasteData {
        id: 9002,
        app_instance_id: desktop_a.id.clone(),
        remote: false,
        paste_type: PasteType::IMAGE.code,
        size: 25 * 1024 * 1024 + 1,
        paste_uuid: "uuid-limit-image".to_owned(),
        ..PasteData::default()
    };
    assert_eq!(
        coord
            .on_local_sync_planned(
                &over_img,
                &TargetSelection::AllEligible,
                &empty_covered,
                false,
                &empty_disallowed,
            )
            .await,
        CloudEnqueueOutcome::PayloadTooLarge
    );

    let over_file = PasteData {
        id: 9003,
        app_instance_id: desktop_a.id.clone(),
        remote: false,
        paste_type: PasteType::FILE.code,
        size: 100 * 1024 * 1024 + 1,
        paste_uuid: "uuid-limit-file".to_owned(),
        ..PasteData::default()
    };
    assert_eq!(
        coord
            .on_local_sync_planned(
                &over_file,
                &TargetSelection::AllEligible,
                &empty_covered,
                false,
                &empty_disallowed,
            )
            .await,
        CloudEnqueueOutcome::PayloadTooLarge
    );

    let snap = desktop_a.app.cloud_transfer_state().snapshot();
    assert!(matches!(
        snap.failed_uploads.get("uuid-limit-text"),
        Some(CloudSyncNotice::ContentTooLarge { .. })
    ));
    assert!(matches!(
        snap.failed_uploads.get("uuid-limit-image"),
        Some(CloudSyncNotice::ImageTooLarge { .. })
    ));
    assert!(matches!(
        snap.failed_uploads.get("uuid-limit-file"),
        Some(CloudSyncNotice::FileTooLarge { .. })
    ));

    // ---- Subcase D: > 64 KiB (<= 2 MiB) text routes via R2 CloudBlobKind::Payload ----
    let large_text = "CrossPaste-Large-Text-Chunk-".repeat(6_000); // ~168 KiB > 64 KiB
    let large_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        large_text.clone(),
        None,
    ));
    let uuid_large_text = "uuid-e2e-large-text-r2-payload";
    let large_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Editor".into()),
                size: large_item.size(),
                hash: large_item.hash().to_owned(),
                paste_appear_item: Some(large_item),
                paste_uuid: uuid_large_text.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    server.state.reset_counters();
    desktop_a
        .app
        .send_paste(large_id, &desktop_b.id)
        .await
        .unwrap();

    wait_until(
        "Desktop B receives >64 KiB R2 text payload",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_large_text)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert_eq!(server.state.r2_put_calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 1);
    let recv_large = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_large_text)
        .unwrap()
        .unwrap();
    match recv_large.paste_appear_item {
        Some(PasteItem::Text(t)) => assert_eq!(t.text, large_text),
        other => panic!("expected Text item, got {other:?}"),
    }

    // ---- Subcase E: Already-synced inline text edited past 64 KiB fails cleanly with notice ----
    let small_uuid = "uuid-e2e-inline-edited-over-64kib";
    let small_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "initial small synced text".into(),
        None,
    ));
    let small_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Editor".into()),
                size: small_item.size(),
                hash: small_item.hash().to_owned(),
                paste_appear_item: Some(small_item),
                paste_uuid: small_uuid.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    desktop_a
        .app
        .send_paste(small_id, &desktop_b.id)
        .await
        .unwrap();
    wait_until(
        "initial small inline text synced to B",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(small_uuid)
                .unwrap()
                .is_some()
        },
    )
    .await;
    let initial_row = desktop_a
        .app
        .paste_dao()
        .get_loaded_paste_data(small_id)
        .unwrap()
        .unwrap();
    let grown_text = "X".repeat(100 * 1024);
    desktop_a
        .app
        .paste_service()
        .update_paste_text_content(small_id, grown_text, &initial_row.hash)
        .unwrap();
    server.state.reset_counters();
    desktop_a
        .app
        .send_paste(small_id, &desktop_b.id)
        .await
        .unwrap();
    let edit_notice = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(n) = notice_rx.recv().await
                && n.paste_uuid() == small_uuid
            {
                return n;
            }
        }
    })
    .await
    .expect("editing synced inline text past 64 KiB must emit EditedInlineContentTooLarge notice");
    assert!(matches!(
        edit_notice,
        CloudSyncNotice::EditedInlineContentTooLarge { .. }
    ));
    assert_eq!(edit_notice.error_code(), "edited_inline_content_too_large");
    assert_eq!(
        edit_notice.i18n_key(),
        "cloud_limit_edited_inline_too_large"
    );
    assert_eq!(
        server.state.put_item_calls.load(Ordering::SeqCst),
        0,
        "must not issue doomed PUT 409 against existing inline item"
    );

    // ---- Subcase F: Editing a retrying >64 KiB text upload cleans up plaintext temp & checkpoint ----
    let cancel_uuid = "uuid-e2e-cancel-cleans-cloud-ul-temp";
    let cancel_text = "Sensitive-Large-Clipboard-Payload-".repeat(4_000); // ~136 KiB > 64 KiB
    let cancel_item = PasteItem::Text(create::text(vec!["text/plain".into()], cancel_text, None));
    let cancel_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Editor".into()),
                size: cancel_item.size(),
                hash: cancel_item.hash().to_owned(),
                paste_appear_item: Some(cancel_item),
                paste_uuid: cancel_uuid.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    // Force R2 PUT failures so the large text payload writes its staged plaintext payload.json
    // and PUT checkpoint into temp/cloud_ul/ and enters retry backoff.
    server.state.fail_next_r2_puts.store(10, Ordering::SeqCst);
    desktop_a
        .app
        .send_paste(cancel_id, &desktop_b.id)
        .await
        .unwrap();

    let cloud_ul_dir = desktop_a
        .app
        .user_data_path_provider()
        .resolve(AppFileType::Temp)
        .join("cloud_ul");
    wait_until(
        "retrying >64 KiB upload persists checkpoint and enters PENDING retry backoff",
        Duration::from_secs(15),
        || async {
            let entry = desktop_a
                .app
                .cloud_sync_store()
                .outbox()
                .get(&server.state.account_id, cancel_uuid)
                .unwrap();
            let has_files = fs::read_dir(&cloud_ul_dir).ok().is_some_and(|entries| {
                entries
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().contains(cancel_uuid))
            });
            has_files
                && entry.is_some_and(|e| {
                    e.status == crosspaste_storage::cloud::CloudOutboxStatus::Pending
                        && e.attempt_count >= 1
                })
        },
    )
    .await;

    // Edit the paste locally without re-sending -> cancels pending upload and MUST immediately
    // delete both the plaintext payload.json and the .put_req.json checkpoint!
    let before_edit = desktop_a
        .app
        .paste_dao()
        .get_loaded_paste_data(cancel_id)
        .unwrap()
        .unwrap();
    desktop_a
        .app
        .paste_service()
        .update_paste_text_content(
            cancel_id,
            "edited short replacement".into(),
            &before_edit.hash,
        )
        .unwrap();
    server.state.fail_next_r2_puts.store(0, Ordering::SeqCst);

    let leftover_files: Vec<String> = fs::read_dir(&cloud_ul_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(cancel_uuid))
        .collect();
    assert!(
        leftover_files.is_empty(),
        "cancelling retrying large-text upload on edit must delete staged plaintext payload and checkpoint, found: {leftover_files:?}"
    );

    desktop_a.app.shutdown().await;
    desktop_b.app.shutdown().await;
}

// ============================================================================
// 7. Mid-upload recipient expansion preserves checkpoint, completes original
//    PUT, and PATCHes the expanded target_scope to deliver to all devices
// ============================================================================

#[tokio::test]
async fn e2e_mid_upload_target_scope_expansion_resumes_and_patches_recipients() {
    let server = MockStageBServer::start().await;
    let mut desktop_a = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    let mut desktop_c = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;

    desktop_a.sign_in(&server.state.email).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_c.sign_in(&server.state.email).await;
    desktop_a.wait_ws_connected().await;
    desktop_b.wait_ws_connected().await;
    desktop_c.wait_ws_connected().await;
    desktop_a.wait_sees_device(&desktop_b.id).await;
    desktop_a.wait_sees_device(&desktop_c.id).await;
    desktop_b.wait_sees_device(&desktop_a.id).await;
    desktop_c.wait_sees_device(&desktop_a.id).await;

    let tmp = tempfile::tempdir().unwrap();
    let src_file = tmp.path().join("shared_report.bin");
    let content = vec![0x3Cu8; 128 * 1024];
    fs::write(&src_file, &content).unwrap();
    let expected_sha = sha256_file_hex(&src_file);

    let uuid_expand = "uuid-e2e-mid-upload-scope-expansion";
    let paste_a = insert_managed_local_file_paste(
        &desktop_a,
        false,
        uuid_expand,
        vec![("shared_report.bin", src_file)],
    );

    // Drop the response of the first PUT AFTER Stage B persists the pending item (scope={B}),
    // forcing Desktop A to enter retry backoff with the persisted checkpoint for {B}.
    server
        .state
        .drop_response_after_persisting_next_put
        .store(true, Ordering::SeqCst);
    server.state.reset_counters();

    desktop_a
        .app
        .send_file_paste(paste_a.id, &desktop_b.id)
        .await
        .unwrap();

    // Wait until the first PUT persisted the pending item on Stage B and Desktop A requeued.
    wait_until(
        "first PUT persisted pending item on server and outbox entered retry backoff",
        Duration::from_secs(10),
        || async {
            let pending_on_server = server
                .state
                .items
                .lock()
                .unwrap()
                .get(uuid_expand)
                .is_some_and(|it| !it.ready);
            let outbox_requeued = desktop_a
                .app
                .cloud_sync_store()
                .outbox()
                .get(&server.state.account_id, uuid_expand)
                .unwrap()
                .is_some_and(|e| {
                    e.status == crosspaste_storage::cloud::CloudOutboxStatus::Pending
                        && e.attempt_count >= 1
                });
            pending_on_server && outbox_requeued
        },
    )
    .await;

    // Now send the SAME paste to Desktop C BEFORE the pending upload completes:
    // `enqueue_in_conn` merges target_scope to {B, C}, increments version, and wakes immediately.
    desktop_a
        .app
        .send_file_paste(paste_a.id, &desktop_c.id)
        .await
        .unwrap();

    // Both Desktop B AND Desktop C must receive the exact file!
    wait_until(
        "Desktop B receives file after checkpoint resume + complete",
        Duration::from_secs(20),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_expand)
                .unwrap()
                .is_some()
        },
    )
    .await;
    wait_until(
        "Desktop C receives file after post-complete target_scope PATCH",
        Duration::from_secs(20),
        || async {
            desktop_c
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_expand)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert!(
        server.state.patch_manifest_calls.load(Ordering::SeqCst) >= 1,
        "expanding target_scope mid-upload must PATCH the expanded recipients after /complete"
    );
    assert_eq!(
        server.state.r2_put_calls.load(Ordering::SeqCst),
        1,
        "blob should only be uploaded to R2 once"
    );

    for (label, desktop) in [("B", &desktop_b), ("C", &desktop_c)] {
        let row = desktop
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(uuid_expand)
            .unwrap()
            .unwrap();
        let paths = get_file_paths(
            row.paste_appear_item.as_ref().unwrap(),
            desktop.app.user_data_path_provider(),
        );
        assert_eq!(paths.len(), 1);
        assert_eq!(
            sha256_file_hex(&paths[0]),
            expected_sha,
            "Desktop {label} file SHA-256 mismatch"
        );
    }

    // Also verify renaming a synced >64 KiB PAYLOAD-backed text card on Desktop A does NOT break
    // subsequently expanding recipients to Desktop C via manifest PATCH (no spurious
    // `EditedInlineContentTooLarge` failure and zero extra R2 PUTs).
    let renamed_uuid = "uuid-e2e-renamed-large-text-expand";
    let large_body = "Large-Renamed-Note-Payload-".repeat(4_000); // ~108 KiB > 64 KiB
    let large_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        large_body.clone(),
        None,
    ));
    let large_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Notes".into()),
                size: large_item.size(),
                hash: large_item.hash().to_owned(),
                paste_appear_item: Some(large_item),
                paste_uuid: renamed_uuid.to_owned(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    desktop_a
        .app
        .send_paste(large_id, &desktop_b.id)
        .await
        .unwrap();
    wait_until(
        "Desktop B receives initial >64 KiB PAYLOAD text before rename",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(renamed_uuid)
                .unwrap()
                .is_some()
        },
    )
    .await;

    // Rename card locally on Desktop A, then send the same card to Desktop C.
    desktop_a
        .app
        .paste_service()
        .update_paste_title(large_id, "Renamed 108 KiB Note")
        .unwrap();
    server.state.reset_counters();
    desktop_a
        .app
        .send_paste(large_id, &desktop_c.id)
        .await
        .unwrap();

    wait_until(
        "Desktop C receives renamed >64 KiB PAYLOAD text via recipient PATCH",
        Duration::from_secs(15),
        || async {
            desktop_c
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(renamed_uuid)
                .unwrap()
                .is_some()
        },
    )
    .await;
    assert_eq!(
        server.state.r2_put_calls.load(Ordering::SeqCst),
        0,
        "expanding renamed PAYLOAD text must reuse existing R2 blob without re-uploading"
    );
    assert!(
        server.state.patch_manifest_calls.load(Ordering::SeqCst) >= 1,
        "expanding renamed PAYLOAD text must PATCH targetScope"
    );
    let recv_c = desktop_c
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(renamed_uuid)
        .unwrap()
        .unwrap();
    match recv_c.paste_appear_item {
        Some(PasteItem::Text(t)) => assert_eq!(t.text, large_body),
        other => panic!("expected Text item on Desktop C, got {other:?}"),
    }

    desktop_a.app.shutdown().await;
    desktop_b.app.shutdown().await;
    desktop_c.app.shutdown().await;
}

#[tokio::test]
async fn e2e_disabling_cloud_receive_blocks_background_recovery_and_preserves_fallback() {
    let server = MockStageBServer::start().await;
    let mut desktop_b = TestDesktop::start_with_cloud(&server.api_base_url, |_| {}).await;
    desktop_b.sign_in(&server.state.email).await;
    desktop_b.wait_ws_connected().await;

    let lan_peer_id = "peer-lan-pause-sender";
    register_lan_peer_in_db(&desktop_b, lan_peer_id);

    let tmp = tempfile::tempdir().unwrap();
    let uuid_paused = "uuid-e2e-cloud-receive-paused-fallback";
    let expected_data = b"preserve-fallback-while-cloud-receive-paused";
    let plain_path = tmp.path().join("paused.txt");
    fs::write(&plain_path, expected_data).unwrap();
    let (plain_sha, plain_size) =
        compute_sha256_hex_and_size(&mut File::open(&plain_path).unwrap()).unwrap();
    let file_info = get_file_info_tree(&plain_path).unwrap();
    let items = create::files(
        vec!["public.file-url".into()],
        None,
        vec!["paused.txt".to_owned()],
        IndexMap::from([("paused.txt".to_owned(), file_info)]),
        None,
    );
    let lan_paste = PasteData {
        id: 201,
        app_instance_id: lan_peer_id.to_owned(),
        remote: true,
        paste_type: PasteType::FILE.code,
        source: Some("Finder".into()),
        size: items.size,
        hash: items.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(items.clone())),
        paste_uuid: uuid_paused.to_owned(),
        ..PasteData::default()
    };
    let cipher_path = tmp.path().join("paused.enc");
    encrypt_blob_v2(
        &server.state.content_key,
        &server.state.account_id,
        uuid_paused,
        0,
        &mut File::open(&plain_path).unwrap(),
        &mut File::create(&cipher_path).unwrap(),
        DEFAULT_CHUNK_SIZE_BYTES,
        None,
    )
    .unwrap();
    let payload = CloudItemPayloadV1 {
        schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
        paste_uuid: uuid_paused.to_owned(),
        paste_type: PasteType::FILE.code,
        source: Some("Finder".into()),
        size: plain_size as i64,
        hash: items.hash.clone(),
        origin_create_time: 1_700_000_002_000,
        target_scope: Some(CloudTargetScope::All),
        appear_item: Some(PasteItem::Files(items)),
        collection: PasteCollection::default(),
        thumbnail_base64: None,
        blobs: vec![CloudBlobDescriptor {
            idx: 0,
            kind: CloudBlobKind::File,
            file_name: "paused.txt".to_owned(),
            relative_path: Some("paused.txt".to_owned()),
            mime_type: None,
            size: plain_size as i64,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            sha256: plain_sha,
        }],
        content_revision: None,
    };

    // Stage a LAN LOADING row so CloudListener records a pending fallback without downloading yet.
    let prep = desktop_b.app.push_sessions().prepare(lan_paste).unwrap();
    server.state.reset_counters();
    let seq = server.state.inject_ready_item_with_blobs(
        "dev-other",
        lan_peer_id,
        "file",
        &payload,
        vec![(0, cipher_path)],
    );
    wait_until(
        "Desktop B persists CloudPendingFallbackEntity",
        Duration::from_secs(10),
        || async {
            desktop_b
                .app
                .cloud_sync_store()
                .sync_state()
                .get(&server.state.account_id)
                .unwrap()
                .is_some_and(|st| st.last_seq >= seq)
        },
    )
    .await;
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 0);

    // Disable local cloud receive while cloud sending remains enabled.
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.cloud_allow_receive = false)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Simulate LAN receive failure + concurrent/direct recovery and download calls while paused.
    desktop_b.app.push_sessions().recover_interrupted().unwrap();
    let manager = desktop_b
        .app
        .cloud_sync_coordinator()
        .blob_download_manager()
        .cloned()
        .expect("blob download manager must be wired");
    manager
        .recover_pending_fallbacks(&server.state.account_id)
        .await;
    let outcome = manager
        .download_pending_fallback(&server.state.account_id, uuid_paused, false, false, false)
        .await;
    assert!(
        matches!(
            outcome,
            crosspaste_app::sync::cloud::blob_download::CloudBlobDownloadOutcome::SkippedByPolicy
        ),
        "expected SkippedByPolicy when cloud receive is disabled, got {outcome:?}"
    );
    manager.enqueue_fallback(&server.state.account_id, uuid_paused, false, false, false);
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Zero downloads, zero local history writes, AND the fallback record stays intact.
    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 0);
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(uuid_paused)
            .unwrap()
            .is_none(),
        "disabled cloud receive must not write cloud files into local history"
    );
    let preserved = desktop_b
        .app
        .cloud_sync_store()
        .pending_fallbacks()
        .get(&server.state.account_id, uuid_paused)
        .unwrap()
        .expect("pending fallback must remain persisted while cloud receive is disabled");
    assert_eq!(preserved.local_paste_id, Some(prep.paste_id));

    // Re-enabling cloud receive resumes coordinator recovery and downloads the preserved fallback.
    desktop_b
        .app
        .config_manager()
        .update(|cfg| cfg.sync.cloud_allow_receive = true)
        .unwrap();

    wait_until(
        "re-enabling cloud receive recovers and commits preserved fallback",
        Duration::from_secs(15),
        || async {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(uuid_paused)
                .unwrap()
                .is_some()
        },
    )
    .await;

    assert_eq!(server.state.downloads_api_calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.r2_get_calls.load(Ordering::SeqCst), 1);
    let loaded = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(uuid_paused)
        .unwrap()
        .unwrap();
    let paths = get_file_paths(
        loaded.paste_appear_item.as_ref().unwrap(),
        desktop_b.app.user_data_path_provider(),
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), expected_data);
    assert!(
        desktop_b
            .app
            .cloud_sync_store()
            .pending_fallbacks()
            .get(&server.state.account_id, uuid_paused)
            .unwrap()
            .is_none(),
        "pending fallback must be cleaned up after recovery succeeds"
    );

    desktop_b.app.shutdown().await;
}
