//! End-to-end integration tests for CrossPaste Cloud Clipboard Phase 2:
//! exercises real [`AppModule`] instances, [`HttpCloudAccountClient`], [`HttpCloudSyncApi`],
//! [`CloudSession`], [`CloudLink`], [`AccountDeviceRegistry`], [`CloudOutbox`], [`CloudListener`],
//! [`CloudSyncCoordinator`], [`CloudRemoteIngestGuard`], [`PasteSyncService`], and
//! [`RemotePasteIngest`] against an in-process Axum HTTP + WebSocket mock `crosspaste-cloud`
//! server implementing the Stage A/B API and `AccountHub` WebSocket contract.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use crosspaste_app::account::{
    CloudLinkState, CloudResult, CloudSyncApi, HttpCloudAccountClient, HttpCloudSyncApi,
};
use crosspaste_app::app_module::AppModule;
use crosspaste_app::bootstrap::Bootstrap;
use crosspaste_app::config::{AppConfig, ConfigManager};
use crosspaste_app::net::HostAndPort;
use crosspaste_app::net::ws::{
    WsClientConnector, WsLivePasteHandler, WsReceiveFuture, WsSessionManager,
};
use crosspaste_app::secure::SecureStore;
use crosspaste_app::state::AppState;
use crosspaste_app::sync::cloud::{CloudListener, CloudListenerConfig, CloudRemoteIngestGuard};
use crosspaste_app::sync::push_session_manager::PushSessionManager;
use crosspaste_app::sync::{RemoteOrigin, RemotePasteIngest, TargetSelection};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::paste::{
    FileInfoTree, PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::cloud_envelope::{
    CloudItemPayloadV1, decrypt_payload_v1, encrypt_payload_v1,
};
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_storage::Database;
use crosspaste_storage::cloud::SqlCloudSyncStore;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::{ConnectInfo, SqlSyncRuntimeInfoDao, sync_state};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

// ============================================================================
// In-process mock crosspaste-cloud HTTP + WebSocket (AccountHub) server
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
            "inlineCipher": if self.deleted { Value::Null } else { self.inline_cipher.clone().map(Value::String).unwrap_or(Value::Null) },
            "blobCount": self.blob_count,
            "createdAt": self.created_at,
            "deleted": self.deleted,
        })
    }
}

struct ConnectedSocket {
    conn_id: u64,
    device_id: String,
    app_instance_id: String,
    tx: mpsc::UnboundedSender<String>,
}

struct MockAccountState {
    account_id: String,
    email: String,
    plan: String,
    key_id: String,
    key_bytes: [u8; 32],
    next_seq: i64,
    devices: HashMap<String, MockDeviceRecord>,
    items: HashMap<String, MockCloudItemRecord>,
    sockets: Vec<ConnectedSocket>,
}

impl MockAccountState {
    fn new(account_id: &str, email: &str, plan: &str) -> Self {
        Self {
            account_id: account_id.to_owned(),
            email: email.to_owned(),
            plan: plan.to_owned(),
            key_id: "key-v1".to_owned(),
            key_bytes: [0x42; 32],
            next_seq: 0,
            devices: HashMap::new(),
            items: HashMap::new(),
            sockets: Vec::new(),
        }
    }

    fn alloc_seq(&mut self) -> i64 {
        self.next_seq += 1;
        self.next_seq
    }

    fn online_device_ids(&self) -> Vec<String> {
        self.sockets
            .iter()
            .map(|s| s.device_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    }

    fn online_app_instance_ids(&self) -> Vec<String> {
        self.sockets
            .iter()
            .map(|s| s.app_instance_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    }

    fn broadcast_all(&mut self, text: &str, exclude_conn_id: Option<u64>) {
        self.sockets.retain(|s| !s.tx.is_closed());
        for s in &self.sockets {
            if exclude_conn_id == Some(s.conn_id) {
                continue;
            }
            let _ = s.tx.send(text.to_owned());
        }
    }
}

struct TokenBinding {
    account_id: String,
    device_id: String,
    app_instance_id: String,
}

struct MockCloudState {
    accounts: Mutex<HashMap<String, MockAccountState>>,
    tokens: Mutex<HashMap<String, TokenBinding>>,
    next_id: AtomicI64,
    put_count: AtomicUsize,
    patch_count: AtomicUsize,
    delete_count: AtomicUsize,
    device_token_count: AtomicUsize,
    offline: AtomicBool,
}

impl MockCloudState {
    fn new() -> Arc<Self> {
        let mut accounts = HashMap::new();
        accounts.insert(
            "acc-main".to_owned(),
            MockAccountState::new("acc-main", "user@shadeborne.com", "cloud_monthly"),
        );
        Arc::new(Self {
            accounts: Mutex::new(accounts),
            tokens: Mutex::new(HashMap::new()),
            next_id: AtomicI64::new(1),
            put_count: AtomicUsize::new(0),
            patch_count: AtomicUsize::new(0),
            delete_count: AtomicUsize::new(0),
            device_token_count: AtomicUsize::new(0),
            offline: AtomicBool::new(false),
        })
    }

    fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::SeqCst);
    }

    fn authenticate(&self, headers: &HeaderMap) -> Option<TokenBinding> {
        let auth = headers.get("authorization")?.to_str().ok()?;
        let token = auth.strip_prefix("Bearer ")?.trim();
        let tokens = self.tokens.lock().unwrap();
        let binding = tokens.get(token)?;
        Some(TokenBinding {
            account_id: binding.account_id.clone(),
            device_id: binding.device_id.clone(),
            app_instance_id: binding.app_instance_id.clone(),
        })
    }

    fn add_virtual_device(
        &self,
        account_id: &str,
        app_instance_id: &str,
        name: &str,
        platform: &str,
    ) {
        let mut accounts = self.accounts.lock().unwrap();
        let acc = accounts.get_mut(account_id).unwrap();
        let device_id = format!("dev-virt-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let rec = MockDeviceRecord {
            device_id: device_id.clone(),
            app_instance_id: app_instance_id.to_owned(),
            name: name.to_owned(),
            platform: platform.to_owned(),
            created_at: 1_700_000_000,
            last_seen_at: Some(1_700_000_000),
            is_owner: false,
        };
        acc.devices.insert(device_id.clone(), rec);
        let frame = json!({
            "type": "device",
            "event": "added",
            "deviceId": device_id,
            "appInstanceId": app_instance_id,
            "name": name,
            "platform": platform,
            "online": false,
            "lastSeenAt": 1_700_000_000
        })
        .to_string();
        acc.broadcast_all(&frame, None);
    }

    fn broadcast_plan(&self, account_id: &str, plan: &str) {
        let mut accounts = self.accounts.lock().unwrap();
        let acc = accounts.get_mut(account_id).unwrap();
        acc.plan = plan.to_owned();
        let frame = json!({ "type": "plan", "plan": plan }).to_string();
        acc.broadcast_all(&frame, None);
    }

    fn inject_cloud_item(
        &self,
        account_id: &str,
        origin_device_id: &str,
        origin_app_instance_id: &str,
        kind: &str,
        payload: &CloudItemPayloadV1,
    ) -> i64 {
        let mut accounts = self.accounts.lock().unwrap();
        let acc = accounts.get_mut(account_id).unwrap();
        let cipher = encrypt_payload_v1(
            &acc.key_bytes,
            account_id,
            payload,
            &payload.paste_uuid,
            true,
        )
        .unwrap();
        let seq = acc.alloc_seq();
        acc.items.insert(
            payload.paste_uuid.clone(),
            MockCloudItemRecord {
                item_id: payload.paste_uuid.clone(),
                seq,
                kind: kind.to_owned(),
                origin_device_id: origin_device_id.to_owned(),
                origin_app_instance_id: Some(origin_app_instance_id.to_owned()),
                key_id: acc.key_id.clone(),
                cipher_size: cipher.len() as i64,
                inline_cipher: Some(base64_encode(&cipher)),
                blob_count: 0,
                created_at: 1_700_000_000,
                deleted: false,
            },
        );
        let frame = json!({ "type": "seq", "seq": seq }).to_string();
        acc.broadcast_all(&frame, None);
        seq
    }

    fn decrypt_stored_payload(
        &self,
        account_id: &str,
        item_id: &str,
    ) -> Option<CloudItemPayloadV1> {
        let accounts = self.accounts.lock().unwrap();
        let acc = accounts.get(account_id)?;
        let item = acc.items.get(item_id)?;
        let b64 = item.inline_cipher.as_deref()?;
        let cipher = base64_decode(b64).ok()?;
        decrypt_payload_v1(&acc.key_bytes, account_id, item_id, &cipher).ok()
    }

    fn put_count(&self) -> usize {
        self.put_count.load(Ordering::SeqCst)
    }

    fn patch_count(&self) -> usize {
        self.patch_count.load(Ordering::SeqCst)
    }

    fn delete_count(&self) -> usize {
        self.delete_count.load(Ordering::SeqCst)
    }

    fn device_token_count(&self) -> usize {
        self.device_token_count.load(Ordering::SeqCst)
    }
}

struct MockCloudServer {
    base_url: String,
    state: Arc<MockCloudState>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockCloudServer {
    async fn start() -> Self {
        let state = MockCloudState::new();
        let app = Router::new()
            .route("/v1/auth/code/start", post(handle_auth_start))
            .route("/v1/auth/code/verify", post(handle_auth_verify))
            .route("/v1/auth/device-token", post(handle_device_token))
            .route("/v1/account", get(handle_get_account))
            .route("/v1/account/content-key", get(handle_get_content_key))
            .route("/v1/devices", get(handle_get_devices))
            .route("/v1/devices/{device_id}", delete(handle_delete_device))
            .route("/v1/items", get(handle_list_items))
            .route(
                "/v1/items/{item_id}",
                get(handle_get_item)
                    .put(handle_put_item)
                    .delete(handle_delete_item),
            )
            .route("/v1/items/{item_id}/manifest", patch(handle_patch_manifest))
            .route("/v1/sync/ws", get(handle_sync_ws))
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            state,
            handle,
        }
    }
}

impl Drop for MockCloudServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
        .into_response()
}

async fn handle_auth_start() -> Response {
    Json(json!({ "challengeId": "ch-1", "expiresIn": 600 })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MockVerifyReq {
    device: MockDeviceReg,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MockDeviceReg {
    app_instance_id: String,
    name: String,
    platform: String,
}

async fn handle_auth_verify(
    State(state): State<Arc<MockCloudState>>,
    Json(body): Json<MockVerifyReq>,
) -> Response {
    let mut accounts = state.accounts.lock().unwrap();
    let acc = accounts.get_mut("acc-main").unwrap();
    let device_id = format!("dev-{}", state.next_id.fetch_add(1, Ordering::SeqCst));
    let is_owner = acc.devices.is_empty();
    let rec = MockDeviceRecord {
        device_id: device_id.clone(),
        app_instance_id: body.device.app_instance_id.clone(),
        name: body.device.name.clone(),
        platform: body.device.platform.clone(),
        created_at: 1_700_000_000,
        last_seen_at: Some(1_700_000_000),
        is_owner,
    };
    acc.devices.insert(device_id.clone(), rec);
    let token = format!(
        "jwt-{device_id}-{}",
        state.next_id.fetch_add(1, Ordering::SeqCst)
    );
    state.tokens.lock().unwrap().insert(
        token.clone(),
        TokenBinding {
            account_id: acc.account_id.clone(),
            device_id: device_id.clone(),
            app_instance_id: body.device.app_instance_id.clone(),
        },
    );
    let frame = json!({
        "type": "device",
        "event": "added",
        "deviceId": device_id,
        "appInstanceId": body.device.app_instance_id,
        "name": body.device.name,
        "platform": body.device.platform,
        "online": false,
        "lastSeenAt": 1_700_000_000
    })
    .to_string();
    acc.broadcast_all(&frame, None);
    Json(json!({
        "accountId": acc.account_id,
        "deviceId": device_id,
        "isNewAccount": false,
        "token": {
            "accessToken": token,
            "expiresIn": 3600,
            "plan": acc.plan,
            "quota": { "storageBytes": 1073741824, "maxItemBytes": 104857600, "retentionDays": 30 }
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MockDeviceTokenReq {
    device_id: String,
}

async fn handle_device_token(
    State(state): State<Arc<MockCloudState>>,
    Json(body): Json<MockDeviceTokenReq>,
) -> Response {
    if state.offline.load(Ordering::SeqCst) {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "upstream_unavailable",
            "simulated offline",
        );
    }
    state.device_token_count.fetch_add(1, Ordering::SeqCst);
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get("acc-main").unwrap();
    let Some(dev) = acc.devices.get(&body.device_id) else {
        return json_error(StatusCode::UNAUTHORIZED, "device_revoked", "device revoked");
    };
    let token = format!(
        "jwt-{}-{}",
        dev.device_id,
        state.next_id.fetch_add(1, Ordering::SeqCst)
    );
    state.tokens.lock().unwrap().insert(
        token.clone(),
        TokenBinding {
            account_id: acc.account_id.clone(),
            device_id: dev.device_id.clone(),
            app_instance_id: dev.app_instance_id.clone(),
        },
    );
    Json(json!({
        "accessToken": token,
        "expiresIn": 3600,
        "plan": acc.plan,
        "quota": { "storageBytes": 1073741824, "maxItemBytes": 104857600, "retentionDays": 30 }
    }))
    .into_response()
}

async fn handle_get_account(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get(&auth.account_id).unwrap();
    Json(json!({
        "accountId": acc.account_id,
        "plan": acc.plan,
        "entitlementEndsAt": Value::Null,
        "entitlements": [],
        "quota": { "storageBytes": 1073741824, "maxItemBytes": 104857600, "retentionDays": 30 },
        "usedBytes": 0,
        "identities": [{ "provider": "email", "subject": acc.email }]
    }))
    .into_response()
}

async fn handle_get_content_key(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get(&auth.account_id).unwrap();
    Json(json!({
        "keyId": acc.key_id,
        "key": base64_encode(&acc.key_bytes),
        "algorithm": "AES-256-GCM",
        "createdAt": 1_700_000_000
    }))
    .into_response()
}

async fn handle_get_devices(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get(&auth.account_id).unwrap();
    let online: HashSet<String> = acc.online_device_ids().into_iter().collect();
    let devices: Vec<Value> = acc
        .devices
        .values()
        .map(|d| {
            json!({
                "deviceId": d.device_id,
                "appInstanceId": d.app_instance_id,
                "name": d.name,
                "platform": d.platform,
                "createdAt": d.created_at,
                "lastSeenAt": d.last_seen_at,
                "online": online.contains(&d.device_id),
                "isCurrent": d.device_id == auth.device_id,
                "isOwner": d.is_owner,
            })
        })
        .collect();
    Json(json!({ "devices": devices })).into_response()
}

async fn handle_delete_device(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    AxumPath(device_id): AxumPath<String>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let mut accounts = state.accounts.lock().unwrap();
    let acc = accounts.get_mut(&auth.account_id).unwrap();
    if let Some(removed) = acc.devices.remove(&device_id) {
        let frame = json!({
            "type": "device",
            "event": "revoked",
            "deviceId": removed.device_id,
            "appInstanceId": removed.app_instance_id,
        })
        .to_string();
        acc.broadcast_all(&frame, None);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct ListItemsQuery {
    after: Option<i64>,
    limit: Option<usize>,
}

async fn handle_list_items(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    Query(query): Query<ListItemsQuery>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let after = query.after.unwrap_or(0);
    let limit = query.limit.unwrap_or(100);
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get(&auth.account_id).unwrap();
    let mut matching: Vec<&MockCloudItemRecord> =
        acc.items.values().filter(|i| i.seq > after).collect();
    matching.sort_by_key(|i| i.seq);
    let has_more = matching.len() > limit;
    let slice: Vec<Value> = matching.iter().take(limit).map(|i| i.to_json()).collect();
    let next_after = matching
        .iter()
        .take(limit)
        .next_back()
        .map_or(after, |i| i.seq);
    Json(json!({
        "items": slice,
        "nextAfter": next_after,
        "hasMore": has_more,
    }))
    .into_response()
}

async fn handle_get_item(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    let accounts = state.accounts.lock().unwrap();
    let acc = accounts.get(&auth.account_id).unwrap();
    match acc.items.get(&item_id) {
        Some(item) => Json(item.to_json()).into_response(),
        None => json_error(StatusCode::NOT_FOUND, "not_found", "no such item"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutItemBody {
    kind: String,
    key_id: String,
    inline_cipher: Option<String>,
    created_at: Option<i64>,
}

async fn handle_put_item(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(body): Json<PutItemBody>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    state.put_count.fetch_add(1, Ordering::SeqCst);
    let mut accounts = state.accounts.lock().unwrap();
    let acc = accounts.get_mut(&auth.account_id).unwrap();
    if let Some(existing) = acc.items.get(&item_id) {
        if existing.deleted {
            return json_error(
                StatusCode::CONFLICT,
                "item_deleted",
                "item has been deleted",
            );
        }
        // Match real AccountHub `putMatchesExisting`: idempotent PUT requires identical origin
        // device, kind, keyId, and ciphertext bytes; any mismatch returns 409 conflict.
        if existing.origin_device_id == auth.device_id
            && existing.kind == body.kind
            && existing.key_id == body.key_id
            && existing.inline_cipher == body.inline_cipher
        {
            return Json(json!({
                "itemId": item_id,
                "complete": true,
                "seq": existing.seq,
            }))
            .into_response();
        }
        return json_error(
            StatusCode::CONFLICT,
            "conflict",
            "itemId already exists with a different origin device or content",
        );
    }
    let cipher_size = body
        .inline_cipher
        .as_deref()
        .and_then(|b| base64_decode(b).ok())
        .map_or(0, |v| v.len() as i64);
    let seq = acc.alloc_seq();
    acc.items.insert(
        item_id.clone(),
        MockCloudItemRecord {
            item_id: item_id.clone(),
            seq,
            kind: body.kind,
            origin_device_id: auth.device_id,
            origin_app_instance_id: Some(auth.app_instance_id),
            key_id: body.key_id,
            cipher_size,
            inline_cipher: body.inline_cipher,
            blob_count: 0,
            created_at: body.created_at.unwrap_or(1_700_000_000),
            deleted: false,
        },
    );
    let frame = json!({ "type": "seq", "seq": seq }).to_string();
    acc.broadcast_all(&frame, None);
    Json(json!({ "itemId": item_id, "complete": true, "seq": seq })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchManifestBody {
    expected_seq: i64,
    key_id: String,
    inline_cipher: String,
}

async fn handle_patch_manifest(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(body): Json<PatchManifestBody>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    state.patch_count.fetch_add(1, Ordering::SeqCst);
    let mut accounts = state.accounts.lock().unwrap();
    let acc = accounts.get_mut(&auth.account_id).unwrap();
    let Some(existing) = acc.items.get(&item_id) else {
        return json_error(StatusCode::NOT_FOUND, "not_found", "no such item");
    };
    if existing.deleted {
        return json_error(
            StatusCode::CONFLICT,
            "item_deleted",
            "item has been deleted",
        );
    }
    if existing.seq != body.expected_seq {
        return json_error(StatusCode::CONFLICT, "seq_conflict", "expectedSeq mismatch");
    }
    let new_seq = acc.alloc_seq();
    let cipher_size = base64_decode(&body.inline_cipher).map_or(0, |v| v.len() as i64);
    let entry = acc.items.get_mut(&item_id).unwrap();
    entry.seq = new_seq;
    entry.key_id = body.key_id;
    entry.inline_cipher = Some(body.inline_cipher);
    entry.cipher_size = cipher_size;
    let frame = json!({ "type": "seq", "seq": new_seq }).to_string();
    acc.broadcast_all(&frame, None);
    Json(json!({ "itemId": item_id, "seq": new_seq })).into_response()
}

async fn handle_delete_item(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    state.delete_count.fetch_add(1, Ordering::SeqCst);
    let mut accounts = state.accounts.lock().unwrap();
    let acc = accounts.get_mut(&auth.account_id).unwrap();
    let seq = acc.alloc_seq();
    let entry = acc
        .items
        .entry(item_id.clone())
        .or_insert_with(|| MockCloudItemRecord {
            item_id: item_id.clone(),
            seq,
            kind: "text".to_owned(),
            origin_device_id: auth.device_id.clone(),
            origin_app_instance_id: Some(auth.app_instance_id.clone()),
            key_id: acc.key_id.clone(),
            cipher_size: 0,
            inline_cipher: None,
            blob_count: 0,
            created_at: 1_700_000_000,
            deleted: true,
        });
    entry.seq = seq;
    entry.deleted = true;
    entry.inline_cipher = None;
    let frame = json!({ "type": "seq", "seq": seq }).to_string();
    acc.broadcast_all(&frame, None);
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_sync_ws(
    State(state): State<Arc<MockCloudState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(auth) = state.authenticate(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    };
    ws.on_upgrade(move |socket| run_mock_ws(state, auth, socket))
}

async fn run_mock_ws(state: Arc<MockCloudState>, auth: TokenBinding, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let conn_id = state.next_id.fetch_add(1, Ordering::SeqCst) as u64;

    {
        let mut accounts = state.accounts.lock().unwrap();
        let acc = accounts.get_mut(&auth.account_id).unwrap();
        acc.sockets.push(ConnectedSocket {
            conn_id,
            device_id: auth.device_id.clone(),
            app_instance_id: auth.app_instance_id.clone(),
            tx: tx.clone(),
        });
        let snapshot = json!({
            "type": "presence",
            "onlineDeviceIds": acc.online_device_ids(),
            "onlineAppInstanceIds": acc.online_app_instance_ids(),
        })
        .to_string();
        let _ = tx.send(snapshot);
        let delta = json!({
            "type": "presence",
            "deviceId": auth.device_id,
            "appInstanceId": auth.app_instance_id,
            "online": true,
            "lastSeenAt": 1_700_000_000
        })
        .to_string();
        acc.broadcast_all(&delta, Some(conn_id));
    }

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sink.send(AxumWsMessage::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            AxumWsMessage::Text(text) => {
                if let Ok(v) = serde_json::from_str::<Value>(&text)
                    && v.get("type").and_then(Value::as_str) == Some("ping")
                {
                    let _ = tx.send(r#"{"type":"pong"}"#.to_owned());
                }
            }
            AxumWsMessage::Close(_) => break,
            _ => {}
        }
    }

    writer.abort();
    let mut accounts = state.accounts.lock().unwrap();
    if let Some(acc) = accounts.get_mut(&auth.account_id) {
        acc.sockets.retain(|s| s.conn_id != conn_id);
        let delta = json!({
            "type": "presence",
            "deviceId": auth.device_id,
            "appInstanceId": auth.app_instance_id,
            "online": false,
            "lastSeenAt": 1_700_000_001
        })
        .to_string();
        acc.broadcast_all(&delta, None);
    }
}

// ============================================================================
// Desktop Test Harness Helpers
// ============================================================================

fn make_app_info(app_instance_id: String) -> AppInfo {
    AppInfo {
        app_instance_id,
        app_version: "3.0.0".into(),
        app_revision: "100".into(),
        user_name: "test-user".into(),
        pairing_version: Some(3),
        max_transport_version: Some(4),
        tls_cert_spki_sha256: None,
    }
}

struct TestDesktop {
    id: String,
    _dir: tempfile::TempDir,
    app: AppModule,
    port: u16,
    key_pair: SecureKeyPair,
}

impl TestDesktop {
    async fn start(id: &str, cloud_url: &str, customize_cfg: impl FnOnce(&mut AppConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key_pair = SecureKeyPair::generate();
        Self::start_in_dir(
            id,
            dir,
            key_pair,
            AppState::default(),
            cloud_url,
            customize_cfg,
        )
        .await
    }

    async fn start_in_dir(
        id: &str,
        dir: tempfile::TempDir,
        key_pair: SecureKeyPair,
        state: AppState,
        cloud_url: &str,
        customize_cfg: impl FnOnce(&mut AppConfig),
    ) -> Self {
        let mut cfg = AppConfig::default();
        cfg.sync.port = 0;
        cfg.sync.enable_discovery = false;
        cfg.sync.enable_cloud_sync = true;
        cfg.sync.enable_cloud_history_backup = false;
        cfg.pasteboard.listening = false;
        customize_cfg(&mut cfg);

        let tls_identity = TlsIdentity::generate();
        let client_cfg_mgr = Arc::new(ConfigManager::for_user_dir(dir.path(), cfg.clone()));
        let cloud_client = Arc::new(HttpCloudAccountClient::with_base_url(
            client_cfg_mgr,
            cloud_url,
        ));
        let mut app = AppModule::new_with_cloud_client(
            Bootstrap {
                user_dir: dir.path().to_path_buf(),
                data_dir: dir.path().to_path_buf(),
                app_instance_id: id.to_owned(),
                secure_key_pair: key_pair.clone(),
                tls_identity,
                config: cfg,
                state,
            },
            None,
            cloud_client,
        )
        .unwrap();
        let port = app.start().await.unwrap();
        Self {
            id: id.to_owned(),
            _dir: dir,
            app,
            port,
            key_pair,
        }
    }

    async fn shutdown_preserving_dir(mut self) -> (tempfile::TempDir, SecureKeyPair, AppState) {
        let state = self.app.state_manager().current();
        self.app.shutdown().await;
        (self._dir, self.key_pair, state)
    }

    async fn sign_in(&self) {
        let res = self
            .app
            .cloud_session()
            .verify_email_code("user@shadeborne.com", "ch-1", "123456")
            .await;
        assert!(
            matches!(res, CloudResult::Ok(())),
            "sign_in failed: {res:?}"
        );
    }

    async fn wait_cloud_connected(&self) {
        let link = self.app.cloud_sync_coordinator().cloud_link().clone();
        wait_until(Duration::from_secs(5), || {
            link.current_state() == CloudLinkState::Connected
        })
        .await;
    }

    async fn wait_known_cloud_device(&self, peer_app_id: &str) {
        let registry = self.app.account_device_registry().clone();
        let peer = peer_app_id.to_owned();
        wait_until(Duration::from_secs(5), || {
            registry.find_device(&peer).is_some()
        })
        .await;
    }

    fn release_item(&self, item: PasteItem, selection: TargetSelection) -> (i64, String) {
        let placeholder = PasteData {
            app_instance_id: self.id.clone(),
            remote: false,
            paste_type: PasteType::INVALID.code,
            paste_collection: PasteCollection {
                paste_items: vec![item.clone()],
            },
            paste_state: paste_state::LOADING,
            create_time: crosspaste_core::time::now_epoch_millis(),
            ..PasteData::default()
        };
        let loading_id = self
            .app
            .paste_dao()
            .create_paste_data(&placeholder, None)
            .unwrap();
        let id = self
            .app
            .paste_release_service()
            .release_local_paste_data(loading_id, vec![item], selection)
            .unwrap()
            .expect("paste should be stored");
        let stored = self
            .app
            .paste_dao()
            .get_loaded_paste_data(id)
            .unwrap()
            .unwrap();
        (id, stored.paste_uuid)
    }

    async fn shutdown(mut self) {
        self.app.shutdown().await;
    }
}

fn make_sync_info(app_id: &str, port: u16, platform: Platform) -> SyncInfo {
    SyncInfo {
        app_info: make_app_info(app_id.to_owned()),
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{app_id}"),
            device_name: format!("Device {app_id}"),
            platform,
            host_info_list: vec![HostInfo {
                network_prefix_length: 8,
                host_address: "127.0.0.1".to_owned(),
                last_seen: 0,
            }],
            port: i32::from(port),
        },
    }
}

async fn pair_on_lan(a: &TestDesktop, b: &TestDesktop) {
    a.app
        .secure_store()
        .save_crypt_public_key(&b.id, &b.key_pair.crypt_public_key_bytes())
        .unwrap();
    b.app
        .secure_store()
        .save_crypt_public_key(&a.id, &a.key_pair.crypt_public_key_bytes())
        .unwrap();
    let info_b = make_sync_info(&b.id, b.port, Platform::MACOS.into_platform());
    let info_a = make_sync_info(&a.id, a.port, Platform::MACOS.into_platform());
    let connect = ConnectInfo {
        network_prefix_length: 8,
        host_address: "127.0.0.1".to_owned(),
    };
    a.app
        .sync_runtime_info_dao()
        .insert_or_update_sync_info(&info_b, Some(&connect))
        .unwrap();
    b.app
        .sync_runtime_info_dao()
        .insert_or_update_sync_info(&info_a, Some(&connect))
        .unwrap();
    a.app.sync_manager().fast_reconnect_disconnected();
    b.app.sync_manager().fast_reconnect_disconnected();

    wait_until(Duration::from_secs(6), || {
        a.app
            .sync_manager()
            .get_sync_handler(&b.id)
            .is_some_and(|h| h.current_sync_runtime_info().connect_state == sync_state::CONNECTED)
            && b.app
                .sync_manager()
                .get_sync_handler(&a.id)
                .is_some_and(|h| {
                    h.current_sync_runtime_info().connect_state == sync_state::CONNECTED
                })
    })
    .await;
}

trait PlatformHelper {
    fn into_platform(self) -> Platform;
}

impl PlatformHelper for &str {
    fn into_platform(self) -> Platform {
        Platform {
            name: self.to_owned(),
            arch: "arm64".to_owned(),
            bit_mode: 64,
            version: "15.0".to_owned(),
        }
    }
}

async fn wait_until_labeled(label: &str, timeout_dur: Duration, mut pred: impl FnMut() -> bool) {
    tokio::time::timeout(timeout_dur, async move {
        while !pred() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("condition timed out: {label}"));
}

async fn wait_until(timeout_dur: Duration, pred: impl FnMut() -> bool) {
    wait_until_labeled("unspecified", timeout_dur, pred).await;
}

// ============================================================================
// Scenario 1: Two desktops cross-network sync all 5 inline types
//             (Text, URL, HTML, RTF, Color) + WS device/presence/plan events
// ============================================================================

#[tokio::test]
async fn e2e_two_desktops_cross_network_sync_text_url_html_rtf_color_and_ws_events() {
    let cloud = MockCloudServer::start().await;
    let desktop_a = TestDesktop::start("desk-a", &cloud.base_url, |_| {}).await;
    let desktop_b = TestDesktop::start("desk-b", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_b.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_b.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device("desk-b").await;
    desktop_b.wait_known_cloud_device("desk-a").await;

    // Verify WS presence shows both devices online in AccountDeviceRegistry.
    wait_until(Duration::from_secs(5), || {
        desktop_a
            .app
            .account_device_registry()
            .current_snapshot()
            .presence
            .contains("desk-b")
    })
    .await;

    // Release all 5 inline types on Desktop A.
    let (_, uuid_text) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Hello CrossPaste Cloud!".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    let (_, uuid_url) = desktop_a.release_item(
        PasteItem::Url(create::url(
            vec!["public.url".into()],
            "https://shadeborne.com/cloud",
            None,
        )),
        TargetSelection::AllEligible,
    );
    let (_, uuid_html) = desktop_a.release_item(
        PasteItem::Html(create::html(
            vec!["public.html".into()],
            "<p><b>Bold</b> Cloud HTML</p>".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    let (_, uuid_rtf) = desktop_a.release_item(
        PasteItem::Rtf(create::rtf(
            vec!["public.rtf".into()],
            r"{\rtf1\ansi Hello RTF}".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    let (_, uuid_color) = desktop_a.release_item(
        PasteItem::Color(create::color(
            vec!["public.color".into()],
            0xFF33_6699u32 as i32,
            None,
        )),
        TargetSelection::AllEligible,
    );

    let all_uuids = [
        uuid_text.clone(),
        uuid_url.clone(),
        uuid_html.clone(),
        uuid_rtf.clone(),
        uuid_color.clone(),
    ];
    wait_until(Duration::from_secs(8), || {
        all_uuids.iter().all(|u| {
            desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(u)
                .unwrap()
                .is_some()
        })
    })
    .await;

    // Assert every type landed with exact payload fidelity & remote=true.
    let recv_text = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_text)
        .unwrap()
        .unwrap();
    assert!(recv_text.remote);
    assert_eq!(recv_text.paste_type, PasteType::TEXT.code);
    assert!(matches!(
        recv_text.paste_appear_item,
        Some(PasteItem::Text(ref t)) if t.text == "Hello CrossPaste Cloud!"
    ));

    let recv_url = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_url)
        .unwrap()
        .unwrap();
    assert_eq!(recv_url.paste_type, PasteType::URL.code);
    assert!(matches!(
        recv_url.paste_appear_item,
        Some(PasteItem::Url(ref u)) if u.url == "https://shadeborne.com/cloud"
    ));

    let recv_html = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_html)
        .unwrap()
        .unwrap();
    assert_eq!(recv_html.paste_type, PasteType::HTML.code);
    assert!(matches!(
        recv_html.paste_appear_item,
        Some(PasteItem::Html(ref h)) if h.html == "<p><b>Bold</b> Cloud HTML</p>"
    ));

    let recv_rtf = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_rtf)
        .unwrap()
        .unwrap();
    assert_eq!(recv_rtf.paste_type, PasteType::RTF.code);
    assert!(matches!(
        recv_rtf.paste_appear_item,
        Some(PasteItem::Rtf(ref r)) if r.rtf == r"{\rtf1\ansi Hello RTF}"
    ));

    let recv_color = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_color)
        .unwrap()
        .unwrap();
    assert_eq!(recv_color.paste_type, PasteType::COLOR.code);
    assert!(matches!(
        recv_color.paste_appear_item,
        Some(PasteItem::Color(ref c)) if c.color == 0xFF33_6699u32 as i32
    ));

    // Verify WS `{"type":"plan"}` triggers `CloudSession::force_refresh_access_token`.
    let before_refresh = cloud.state.device_token_count();
    cloud.state.broadcast_plan("acc-main", "cloud_yearly");
    wait_until(Duration::from_secs(5), || {
        cloud.state.device_token_count() > before_refresh
    })
    .await;

    desktop_a.shutdown().await;
    desktop_b.shutdown().await;
}

// ============================================================================
// Scenario 2: Same-account devices on same LAN use LAN-first with ZERO cloud writes
// ============================================================================

#[tokio::test]
async fn e2e_same_account_lan_devices_prefer_lan_with_zero_cloud_writes() {
    let cloud = MockCloudServer::start().await;
    let desktop_a = TestDesktop::start("lan-a", &cloud.base_url, |_| {}).await;
    let desktop_b = TestDesktop::start("lan-b", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_b.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_b.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device("lan-b").await;
    desktop_b.wait_known_cloud_device("lan-a").await;
    pair_on_lan(&desktop_a, &desktop_b).await;

    let (_, uuid) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "LAN first zero cloud!".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );

    wait_until(Duration::from_secs(5), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&uuid)
            .unwrap()
            .is_some()
    })
    .await;

    // Wait briefly to confirm no delayed cloud upload occurs.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        cloud.state.put_count(),
        0,
        "LAN-covered same-account delivery must perform zero cloud writes"
    );
    assert!(
        desktop_a
            .app
            .cloud_sync_store()
            .outbox()
            .list_by_account("acc-main")
            .unwrap()
            .is_empty()
    );

    desktop_a.shutdown().await;
    desktop_b.shutdown().await;
}

// ============================================================================
// Scenario 3: LAN disconnect / failure falls back to cloud without duplicates
// ============================================================================

#[tokio::test]
async fn e2e_lan_failure_falls_back_to_cloud_reusing_uuid_without_duplicates() {
    let cloud = MockCloudServer::start().await;
    let desktop_a = TestDesktop::start("fb-a", &cloud.base_url, |_| {}).await;
    let desktop_b = TestDesktop::start("fb-b", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_b.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_b.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device("fb-b").await;
    desktop_b.wait_known_cloud_device("fb-a").await;
    pair_on_lan(&desktop_a, &desktop_b).await;

    // Register a third offline cloud device `fb-c` so Desktop A initially uploads to cloud with
    // `IncludeDevices(["fb-c"])` while planning LAN delivery for `fb-b`.
    cloud
        .state
        .add_virtual_device("acc-main", "fb-c", "Offline C", "windows");
    desktop_a.wait_known_cloud_device("fb-c").await;

    // Break LAN reachability to `fb-b` on Desktop A by closing `fb-b`'s LAN server? Instead,
    // point Desktop A's stored LAN port for `fb-b` to a closed port AND shut down `fb-b`?
    // Better: shut down a fresh `fb-b`'s LAN? Even simpler and deterministic: release item 1
    // while `fb-b` is LAN-connected, then ALSO inject a cloud fallback for the SAME `pasteUuid`,
    // AND release item 2 after `fb-b` disconnects from LAN (simulating offline LAN -> cloud)!
    //
    // Part A: Simultaneous LAN delivery + cloud fallback for the exact same pasteUuid produces
    //         ZERO duplicates on `fb-b` (L2 pasteUuid dedup).
    let (_, uuid_both) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "LAN plus cloud dedup".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    // `fb-b` receives via LAN; cloud also received PUT (for `fb-c`) with IncludeDevices(["fb-c"]).
    wait_until(Duration::from_secs(5), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&uuid_both)
            .unwrap()
            .is_some()
            && cloud.state.put_count() >= 1
    })
    .await;

    // Now simulate a manual/fallback retarget of that exact same pasteUuid to `fb-b` via
    // `CloudOutbox::enqueue_upload(..., is_fallback=true)` -> executes GET + PATCH /manifest!
    let local_id = desktop_a
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&uuid_both)
        .unwrap()
        .unwrap()
        .id;
    desktop_a
        .app
        .cloud_sync_coordinator()
        .cloud_outbox()
        .enqueue_upload(
            "acc-main",
            &uuid_both,
            Some(local_id),
            CloudTargetScope::include_devices(["fb-b"]),
            true,
        );
    wait_until(Duration::from_secs(5), || cloud.state.patch_count() >= 1).await;
    // Wait for `fb-b` to process the patched seq and confirm it STILL has exactly 1 row!
    let target_seq = cloud
        .state
        .accounts
        .lock()
        .unwrap()
        .get("acc-main")
        .unwrap()
        .next_seq;
    wait_until(Duration::from_secs(5), || {
        desktop_b
            .app
            .cloud_sync_store()
            .sync_state()
            .get("acc-main")
            .unwrap()
            .is_some_and(|s| s.last_seq >= target_seq)
    })
    .await;
    let matching_rows: Vec<_> = desktop_b
        .app
        .paste_dao()
        .get_paste_data_list(20)
        .unwrap()
        .into_iter()
        .filter(|p| p.paste_uuid == uuid_both)
        .collect();
    assert_eq!(
        matching_rows.len(),
        1,
        "LAN + cloud fallback must never create duplicates"
    );

    // Part B: Remove LAN pairing on Desktop A (simulating LAN outage/disconnect while `fb-b`
    // remains on Cloud) -> Desktop A automatically routes via Cloud to `fb-b`!
    desktop_a.app.sync_manager().remove_sync_handler("fb-b");
    let _ = desktop_a
        .app
        .sync_runtime_info_dao()
        .delete_sync_runtime_info("fb-b");
    wait_until(Duration::from_secs(5), || {
        desktop_a
            .app
            .sync_manager()
            .get_sync_handler("fb-b")
            .is_none()
    })
    .await;

    let (_, uuid_offline_lan) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Fell back to cloud after LAN loss".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    wait_until(Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&uuid_offline_lan)
            .unwrap()
            .is_some()
    })
    .await;

    desktop_a.shutdown().await;
    desktop_b.shutdown().await;
}

// ============================================================================
// Scenario 4: Apple Universal Clipboard excludes Apple cloud devices but
//             reaches non-Apple (Windows/Linux) cloud devices
// ============================================================================

#[tokio::test]
async fn e2e_apple_universal_clipboard_excludes_apple_cloud_devices_and_reaches_windows() {
    let cloud = MockCloudServer::start().await;
    let desktop_mac_sender = TestDesktop::start("mac-sender", &cloud.base_url, |_| {}).await;

    desktop_mac_sender.sign_in().await;
    desktop_mac_sender.wait_cloud_connected().await;

    // 1. Account has ONLY Apple cloud peer devices (`macos` and `ios`, explicit regardless of
    //    test host OS). Universal Clipboard paste MUST produce ZERO cloud writes!
    cloud
        .state
        .add_virtual_device("acc-main", "mac-peer", "Mac Peer", "macos");
    cloud
        .state
        .add_virtual_device("acc-main", "ios-peer", "iPhone", "ios");
    desktop_mac_sender.wait_known_cloud_device("mac-peer").await;
    desktop_mac_sender.wait_known_cloud_device("ios-peer").await;

    let (_, _uuid_apple_only) = desktop_mac_sender.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Apple only universal clipboard".into(),
            None,
        )),
        TargetSelection::exclude_apple_platforms(),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cloud.state.put_count(),
        0,
        "Universal Clipboard must not upload when only Apple cloud devices exist"
    );

    // 2. Add a Windows cloud device -> Universal Clipboard uploads with ExcludePlatforms([macos, ios, ipados]).
    cloud
        .state
        .add_virtual_device("acc-main", "win-peer", "Windows PC", "windows");
    desktop_mac_sender.wait_known_cloud_device("win-peer").await;

    let (_, uuid_uc) = desktop_mac_sender.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Universal Clipboard for Windows".into(),
            None,
        )),
        TargetSelection::exclude_apple_platforms(),
    );

    wait_until(Duration::from_secs(5), || cloud.state.put_count() == 1).await;

    // Verify encrypted cloud payload encodes ExcludePlatforms(macos, ios, ipados).
    let uploaded_payload = cloud
        .state
        .decrypt_stored_payload("acc-main", &uuid_uc)
        .expect("uploaded payload should decrypt");
    assert!(matches!(
        uploaded_payload.effective_target_scope(),
        CloudTargetScope::ExcludePlatforms { platforms, .. }
            if platforms.iter().any(|p| p == "macos")
                && platforms.iter().any(|p| p == "ios")
                && platforms.iter().any(|p| p == "ipados")
    ));

    let target_seq = cloud
        .state
        .accounts
        .lock()
        .unwrap()
        .get("acc-main")
        .unwrap()
        .next_seq;

    let run_platform_listener = |peer_id: &str, platform: Platform| {
        let base_url = cloud.base_url.clone();
        let peer_id = peer_id.to_owned();
        async move {
            let dir = tempfile::tempdir().unwrap();
            let db = Arc::new(Database::open_in_memory().unwrap());
            let store = Arc::new(SqlCloudSyncStore::new(db.clone()));
            let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
            let app_info = make_app_info(peer_id);
            let dao = Arc::new(SqlPasteDao::new(app_info.clone(), db.clone(), paths));
            let peers = Arc::new(SqlSyncRuntimeInfoDao::new(db));
            let cfg = Arc::new(ConfigManager::for_user_dir(
                dir.path(),
                AppConfig::default(),
            ));
            let client = Arc::new(HttpCloudAccountClient::with_base_url(
                cfg.clone(),
                &base_url,
            ));
            let session = crosspaste_app::account::CloudSession::new(
                app_info.clone(),
                client,
                crosspaste_app::account::CloudDeviceKey::new(Arc::new(SecureKeyPair::generate())),
                Arc::new(crosspaste_app::account::StateCloudSessionStore::new(
                    Arc::new(crosspaste_app::state::StateManager::for_user_dir(
                        dir.path(),
                        AppState::default(),
                    )),
                )),
                Arc::new(crosspaste_app::account::InMemoryCloudContentKeyStore::default()),
            );
            assert!(matches!(
                session
                    .verify_email_code("user@shadeborne.com", "ch-1", "123456")
                    .await,
                CloudResult::Ok(())
            ));
            let sync_api: Arc<dyn CloudSyncApi> =
                Arc::new(HttpCloudSyncApi::new(session.clone(), cfg));
            let key_mgr = Arc::new(crosspaste_app::account::CloudContentKeyManager::new(
                sync_api.clone(),
                session.content_key_store().clone(),
                Some(store.clone()),
            ));
            let link = crosspaste_app::account::CloudLink::new(
                session.clone(),
                sync_api.clone(),
                crosspaste_app::account::CloudLinkConfig::default(),
            );
            let guard =
                CloudRemoteIngestGuard::new(session.clone(), dao.clone(), store.clone(), None);
            let ingest = Arc::new(
                RemotePasteIngest::new(dao.clone(), peers, &AppConfig::default()).with_guard(guard),
            );
            let listener = CloudListener::new(
                app_info,
                platform,
                session,
                sync_api,
                link,
                key_mgr,
                store.clone(),
                dao.clone(),
                ingest,
                None,
                None,
                CloudListenerConfig::default(),
            );
            listener.catch_up_once("acc-main", false).await;
            (dao, store, dir)
        }
    };

    // Verify a macOS CloudListener consumes the seq and skips at L1.5 (0 local rows),
    // deterministically on any host OS (macOS, Linux, or Windows).
    let (mac_dao, mac_store, _mac_dir) = run_platform_listener(
        "mac-peer",
        Platform {
            name: Platform::MACOS.into(),
            arch: "aarch64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        },
    )
    .await;
    assert!(
        mac_store
            .sync_state()
            .get("acc-main")
            .unwrap()
            .is_some_and(|s| s.last_seq >= target_seq),
        "macOS cloud peer must advance last_seq past the excluded Universal Clipboard item"
    );
    assert!(
        mac_dao
            .get_no_delete_paste_data_by_uuid(&uuid_uc)
            .unwrap()
            .is_none(),
        "macOS cloud peer must skip Apple-excluded Universal Clipboard item"
    );

    // Verify a Windows CloudListener pointing at the exact same cloud server DOES ingest it!
    let (win_dao, _win_store, _win_dir) = run_platform_listener(
        "win-peer",
        Platform {
            name: Platform::WINDOWS.into(),
            arch: "x86_64".into(),
            bit_mode: 64,
            version: "11".into(),
        },
    )
    .await;
    assert!(
        win_dao
            .get_loaded_paste_data_by_uuid(&uuid_uc)
            .unwrap()
            .is_some(),
        "Windows cloud peer must ingest Universal Clipboard item"
    );

    desktop_mac_sender.shutdown().await;
}

// ============================================================================
// Scenario 5: Explicit user delete propagates across devices, out-of-order
//             late LAN delivery (non-file & file finalize) never resurrects,
//             and automatic cleanup does NOT propagate DELETE
// ============================================================================

#[tokio::test]
async fn e2e_explicit_delete_syncs_blocks_late_lan_resurrection_and_cleanup_stays_local() {
    let cloud = MockCloudServer::start().await;
    let desktop_a = TestDesktop::start("del-a", &cloud.base_url, |_| {}).await;
    let desktop_b = TestDesktop::start("del-b", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_b.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_b.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device("del-b").await;
    desktop_b.wait_known_cloud_device("del-a").await;

    // 1. Sync item 1 (explicit delete) and item 2 (auto-cleanup local only).
    let (id_a1, uuid_del) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Delete me everywhere".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );
    let (_id_a2, uuid_keep) = desktop_a.release_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "Keep on cloud during local clear".into(),
            None,
        )),
        TargetSelection::AllEligible,
    );

    wait_until(Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&uuid_del)
            .unwrap()
            .is_some()
            && desktop_b
                .app
                .paste_dao()
                .get_loaded_paste_data_by_uuid(&uuid_keep)
                .unwrap()
                .is_some()
    })
    .await;

    // 2. Explicit user delete on Desktop A propagates tombstone to Desktop B.
    desktop_a.app.paste_service().delete_paste(id_a1).unwrap();
    assert!(
        desktop_a
            .app
            .cloud_sync_store()
            .tombstones()
            .exists("acc-main", &uuid_del)
            .unwrap()
    );
    wait_until(Duration::from_secs(6), || {
        cloud.state.delete_count() == 1
            && desktop_b
                .app
                .cloud_sync_store()
                .tombstones()
                .exists("acc-main", &uuid_del)
                .unwrap()
            && desktop_b
                .app
                .paste_dao()
                .get_no_delete_paste_data_by_uuid(&uuid_del)
                .unwrap()
                .is_none()
    })
    .await;

    // 3. Simulate out-of-order late LAN delivery to Desktop B with the tombstoned pasteUuid:
    //    (a) Live non-file LAN delivery via RemotePasteIngest
    let lan_info = make_sync_info("del-a", desktop_a.port, Platform::MACOS.into_platform());
    desktop_b
        .app
        .sync_runtime_info_dao()
        .insert_or_update_sync_info(&lan_info, None)
        .unwrap();
    let guard_b = CloudRemoteIngestGuard::new(
        desktop_b.app.cloud_session().clone(),
        desktop_b.app.paste_dao().clone(),
        desktop_b.app.cloud_sync_store().clone(),
        None,
    );
    let ingest_b = Arc::new(
        RemotePasteIngest::new(
            desktop_b.app.paste_dao().clone(),
            desktop_b.app.sync_runtime_info_dao().clone(),
            &AppConfig::default(),
        )
        .with_guard(guard_b),
    );
    let late_text = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "Delete me everywhere".into(),
        None,
    ));
    let late_lan_paste = PasteData {
        id: 77,
        app_instance_id: "del-a".into(),
        remote: true,
        paste_type: PasteType::TEXT.code,
        hash: late_text.hash().to_owned(),
        size: late_text.size(),
        paste_appear_item: Some(late_text),
        paste_state: paste_state::LOADED,
        paste_uuid: uuid_del.clone(),
        ..PasteData::default()
    };
    let landed = ingest_b
        .ingest_live_non_file(
            late_lan_paste,
            RemoteOrigin::lan("del-a", None),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        landed, None,
        "late LAN delivery of tombstoned UUID must be suppressed"
    );
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_no_delete_paste_data_by_uuid(&uuid_del)
            .unwrap()
            .is_none()
    );

    //    (b) In-flight chunked file push whose tombstone arrives BEFORE finalize():
    let file_uuid = "uuid-inflight-file-tombstone";
    let files_item = create::files(
        Vec::new(),
        None,
        vec!["report.bin".into()],
        [(
            "report.bin".into(),
            FileInfoTree::File {
                size: 4,
                hash: "h-report".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let file_paste = PasteData {
        id: 88,
        app_instance_id: "del-a".into(),
        remote: true,
        paste_type: PasteType::FILE.code,
        hash: files_item.hash.clone(),
        size: files_item.size,
        paste_appear_item: Some(PasteItem::Files(files_item)),
        paste_uuid: file_uuid.into(),
        ..PasteData::default()
    };
    let push_sessions = PushSessionManager::new(
        desktop_b.app.paste_dao().clone(),
        desktop_b.app.user_data_path_provider().clone(),
        desktop_b.app.secure_store().secure_key_pair().clone(),
        &AppConfig::default(),
    )
    .with_remote_ingest(ingest_b.clone());
    let prepared = push_sessions
        .prepare_with_origin(
            file_paste,
            RemoteOrigin::lan("del-a", None),
            Default::default(),
        )
        .unwrap();
    // Tombstone arrives while file transfer is in flight!
    desktop_b
        .app
        .cloud_sync_store()
        .tombstones()
        .upsert("acc-main", file_uuid, 1_700_000_000_000)
        .unwrap();
    // Final chunk arrives -> finalize must suppress commit and discard files instead of resurrecting!
    push_sessions
        .upload_chunk(
            prepared.paste_id,
            "del-a",
            &prepared.session_token,
            0,
            b"data",
        )
        .unwrap();
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_no_delete_paste_data_by_uuid(file_uuid)
            .unwrap()
            .is_none(),
        "tombstoned in-flight file push must never resurrect on finalize"
    );

    // 4. Automatic / bulk cleanup (`clear_untagged_pastes`) must NOT write tombstones or send DELETE.
    let deletes_before = cloud.state.delete_count();
    desktop_a.app.clear_untagged_pastes().unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        cloud.state.delete_count(),
        deletes_before,
        "automatic/bulk local cleanup must not propagate cloud DELETE"
    );
    assert!(
        !desktop_a
            .app
            .cloud_sync_store()
            .tombstones()
            .exists("acc-main", &uuid_keep)
            .unwrap()
    );
    assert!(
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&uuid_keep)
            .unwrap()
            .is_some(),
        "Desktop B must retain item cleared locally by Desktop A's automatic cleanup"
    );

    desktop_a.shutdown().await;
    desktop_b.shutdown().await;
}

// ============================================================================
// Scenario 6: Desktop cloud-to-LAN relay reaches Chrome Extension and unsigned
//             LAN peer, skips same-account LAN peer, and LAN-origin items NEVER
//             upload back to cloud
// ============================================================================

struct RecordingExtensionHandler {
    received: Mutex<Vec<PasteData>>,
}

impl WsLivePasteHandler for RecordingExtensionHandler {
    fn receive_live_paste<'a>(
        &'a self,
        _peer: String,
        paste: PasteData,
        _relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        self.received.lock().unwrap().push(paste);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn e2e_desktop_cloud_relay_reaches_extension_skips_same_account_and_lan_never_loops_to_cloud()
{
    let cloud = MockCloudServer::start().await;

    // Desktop A: signed into Account X, enableClipboardRelay = true.
    let desktop_a = TestDesktop::start("relay-hub", &cloud.base_url, |cfg| {
        cfg.sync.enable_clipboard_relay = true;
    })
    .await;
    // Desktop U: NOT signed into any cloud account, paired on LAN with Desktop A.
    let desktop_unsigned = TestDesktop::start("lan-unsigned", &cloud.base_url, |_| {}).await;
    // Desktop S: signed into the SAME Account X, paired on LAN with Desktop A.
    let desktop_same_acct = TestDesktop::start("lan-same-acct", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_same_acct.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_same_acct.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device("lan-same-acct").await;
    desktop_same_acct.wait_known_cloud_device("relay-hub").await;

    pair_on_lan(&desktop_a, &desktop_unsigned).await;
    pair_on_lan(&desktop_a, &desktop_same_acct).await;

    // Connect a real Chrome Extension over WebSocket to Desktop A (not signed into Account X).
    let ext_id = "ext-chrome-1";
    let ext_key_pair = SecureKeyPair::generate();
    let ext_db = Arc::new(Database::open_in_memory().unwrap());
    let ext_secure_dao = Arc::new(SqlSecureDao::new(ext_db));
    let ext_secure = Arc::new(SecureStore::with_tls_identity(
        Arc::new(ext_key_pair.clone()),
        Arc::new(TlsIdentity::generate()),
        ext_secure_dao,
    ));
    ext_secure
        .save_crypt_public_key(&desktop_a.id, &desktop_a.key_pair.crypt_public_key_bytes())
        .unwrap();
    desktop_a
        .app
        .secure_store()
        .save_crypt_public_key(ext_id, &ext_key_pair.crypt_public_key_bytes())
        .unwrap();
    let ext_info = SyncInfo {
        app_info: make_app_info(ext_id.into()),
        endpoint_info: EndpointInfo {
            device_id: "dev-ext-1".into(),
            device_name: "Chrome Extension".into(),
            platform: Platform::CHROME_EXTENSION.into_platform(),
            host_info_list: Vec::new(),
            port: 0,
        },
    };
    desktop_a
        .app
        .sync_manager()
        .trust_sync_info(&ext_info, None, None);
    let ext_handler = Arc::new(RecordingExtensionHandler {
        received: Mutex::new(Vec::new()),
    });
    let ext_sessions = Arc::new(WsSessionManager::default());
    let ext_connector = WsClientConnector::new(
        make_app_info(ext_id.into()),
        ext_secure,
        ext_sessions.clone(),
    )
    .with_paste_sync(ext_handler.clone());
    ext_connector.connect_now(&desktop_a.id, HostAndPort::new("127.0.0.1", desktop_a.port));
    wait_until_labeled("ext_connected", Duration::from_secs(5), || {
        ext_sessions.is_connected(&desktop_a.id)
            && desktop_a
                .app
                .sync_manager()
                .get_sync_handler(ext_id)
                .is_some_and(|h| {
                    h.current_sync_runtime_info().connect_state == sync_state::CONNECTED
                })
    })
    .await;

    // Wait for Desktop A's initial empty-account bootstrap so the injected cloud item is treated
    // as a live single delivery (`relay_eligible = true`).
    wait_until_labeled("desktop_a_bootstrap", Duration::from_secs(5), || {
        desktop_a
            .app
            .cloud_sync_store()
            .sync_state()
            .get("acc-main")
            .unwrap()
            .is_some_and(|s| s.last_sync_at > 0)
    })
    .await;

    // Inject a cloud item originating from a remote cloud device targeting ONLY `relay-hub`
    // (so `lan-same-acct` won't ingest it from Cloud, cleanly proving Desktop A's LAN relay
    // skips same-account LAN peers while delivering to Chrome Extension + unsigned LAN desktop).
    let cloud_uuid = "uuid-cloud-relay-1";
    let cloud_text = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "Relayed from Cloud to Chrome Ext & Unsigned LAN".into(),
        None,
    ));
    let payload = CloudItemPayloadV1 {
        schema_version: CloudItemPayloadV1::SCHEMA_VERSION,
        paste_uuid: cloud_uuid.into(),
        paste_type: PasteType::TEXT.code,
        source: Some("RemoteCloudApp".into()),
        size: cloud_text.size(),
        hash: cloud_text.hash().to_owned(),
        origin_create_time: 1_700_000_000_000,
        target_scope: Some(CloudTargetScope::include_devices(["relay-hub"])),
        appear_item: Some(cloud_text),
        collection: PasteCollection::default(),
        thumbnail_base64: None,
        blobs: Vec::new(),
        content_revision: None,
    };
    cloud.state.inject_cloud_item(
        "acc-main",
        "dev-remote-phone",
        "phone-cloud-origin",
        "text",
        &payload,
    );

    // 1. Desktop A ingests from cloud, Chrome Extension receives via WS relay, and Unsigned LAN
    //    Desktop receives via LAN relay!
    wait_until_labeled("desktop_a_cloud_ingest", Duration::from_secs(6), || {
        desktop_a
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(cloud_uuid)
            .unwrap()
            .is_some()
    })
    .await;
    wait_until_labeled("unsigned_lan_relay", Duration::from_secs(6), || {
        desktop_unsigned
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(cloud_uuid)
            .unwrap()
            .is_some()
    })
    .await;
    wait_until_labeled("chrome_extension_relay", Duration::from_secs(6), || {
        ext_handler
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.paste_uuid == cloud_uuid)
    })
    .await;

    // 2. Same-account LAN peer MUST NOT receive a LAN relay from Desktop A!
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        desktop_same_acct
            .app
            .paste_dao()
            .get_no_delete_paste_data_by_uuid(cloud_uuid)
            .unwrap()
            .is_none(),
        "cloud-to-LAN relay must skip same-account LAN peers"
    );

    // 3. Reverse direction: Chrome Extension pushes a paste over LAN to Desktop A.
    //    Desktop A ingests it as remote=true and MUST NEVER upload it back to Cloud!
    let puts_before = cloud.state.put_count();
    let ext_uuid = "uuid-from-chrome-ext";
    let ext_text = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "From Chrome Extension via LAN".into(),
        None,
    ));
    let ext_paste = PasteData {
        id: 501,
        app_instance_id: ext_id.into(),
        remote: false,
        paste_type: PasteType::TEXT.code,
        hash: ext_text.hash().to_owned(),
        size: ext_text.size(),
        paste_appear_item: Some(ext_text),
        paste_state: paste_state::LOADED,
        paste_uuid: ext_uuid.into(),
        ..PasteData::default()
    };
    ext_sessions
        .send_paste(&desktop_a.id, &ext_paste, Vec::new(), false, true)
        .await
        .unwrap();

    wait_until(Duration::from_secs(5), || {
        desktop_a
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(ext_uuid)
            .unwrap()
            .is_some()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cloud.state.put_count(),
        puts_before,
        "LAN-received remote paste must never be uploaded to Cloud"
    );

    ext_sessions.stop().await;
    desktop_a.shutdown().await;
    desktop_unsigned.shutdown().await;
    desktop_same_acct.shutdown().await;
}

// ============================================================================
// Scenario 7: Edited re-send (Cloud & LAN) + stale guard + 64 KiB manual send
//             error + offline cold-start network recovery
// ============================================================================

#[tokio::test]
async fn e2e_edited_resend_oversized_manual_send_and_offline_cold_start_wake() {
    let cloud = MockCloudServer::start().await;
    let desktop_a = TestDesktop::start("desk-edit-a", &cloud.base_url, |_| {}).await;
    let desktop_b = TestDesktop::start("desk-edit-b", &cloud.base_url, |_| {}).await;

    desktop_a.sign_in().await;
    desktop_b.sign_in().await;
    desktop_a.wait_cloud_connected().await;
    desktop_b.wait_cloud_connected().await;
    desktop_a.wait_known_cloud_device(&desktop_b.id).await;

    // 1. Initial cross-network text sync ("v1") via Cloud.
    let v1_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "initial v1 text".into(),
        None,
    ));
    let v1_hash = v1_item.hash().to_owned();
    let (v1_id, edit_uuid) = desktop_a.release_item(v1_item.clone(), TargetSelection::AllEligible);
    wait_until_labeled("b_receives_v1", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&edit_uuid)
            .unwrap()
            .is_some()
    })
    .await;

    // Attach a receiver-side tag to B's v1 row; in-place sync updates MUST preserve both row ID
    // and tag associations across Cloud and LAN.
    let b_v1_row = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&edit_uuid)
        .unwrap()
        .unwrap();
    let tag_id = desktop_b
        .app
        .paste_tag_dao()
        .create_paste_tag("Important", 0xFF00_88FF)
        .unwrap();
    desktop_b
        .app
        .paste_tag_dao()
        .switch_pin_paste_tag(b_v1_row.id, tag_id)
        .unwrap();
    assert_eq!(
        desktop_b
            .app
            .paste_tag_dao()
            .get_paste_tags(b_v1_row.id)
            .unwrap(),
        vec![tag_id]
    );

    // 2. Edit in place on Desktop A ("v1" -> "v2"), preserving pasteUuid & bumping contentRevision,
    //    then manually re-send to cloud-only Desktop B -> Desktop B MUST update in place to "v2"
    //    while preserving its row ID and tag!
    let edit_outcome = desktop_a
        .app
        .paste_service()
        .update_paste_text_content(v1_id, "edited v2 via cloud".into(), &v1_hash)
        .unwrap();
    assert_eq!(
        edit_outcome,
        crosspaste_app::paste::content_editor::PasteEditOutcome::Updated
    );
    desktop_a
        .app
        .send_paste(v1_id, &desktop_b.id)
        .await
        .expect("manual cloud resend after edit must succeed");
    wait_until_labeled("b_updates_to_v2_via_cloud", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&edit_uuid)
            .unwrap()
            .is_some_and(|p| {
                p.content_revision() == 1
                    && matches!(
                        p.paste_appear_item.as_ref(),
                        Some(PasteItem::Text(t)) if t.text == "edited v2 via cloud"
                    )
            })
    })
    .await;
    let b_v2_row = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&edit_uuid)
        .unwrap()
        .unwrap();
    assert_eq!(
        b_v2_row.id, b_v1_row.id,
        "Cloud update must preserve row ID"
    );
    assert_eq!(
        desktop_b
            .app
            .paste_tag_dao()
            .get_paste_tags(b_v2_row.id)
            .unwrap(),
        vec![tag_id],
        "Cloud in-place update must preserve existing PasteTagEntity associations"
    );

    // 3. Oversized manual send (> 2 MiB non-file cloud limit) to cloud-only Desktop B
    //    MUST fail explicitly instead of returning Ok(()) and enqueueing a doomed outbox row.
    let big_text = "A".repeat(2 * 1024 * 1024 + 1024);
    let big_item = PasteItem::Text(create::text(vec!["text/plain".into()], big_text, None));
    let big_uuid = "uuid-e2e-oversized-manual";
    let big_id = desktop_a
        .app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop_a.id.clone(),
                remote: false,
                paste_type: PasteType::TEXT.code,
                source: Some("Editor".into()),
                size: big_item.size(),
                hash: big_item.hash().to_owned(),
                paste_appear_item: Some(big_item),
                paste_uuid: big_uuid.into(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let oversized_res = desktop_a.app.send_paste(big_id, &desktop_b.id).await;
    assert!(
        oversized_res.is_err(),
        "manual cloud send exceeding 2 MiB non-file cloud limit must return an explicit error"
    );
    assert!(
        desktop_a
            .app
            .cloud_sync_store()
            .outbox()
            .get("acc-main", big_uuid)
            .unwrap()
            .is_none(),
        "oversized payload must not enqueue a doomed outbox row"
    );

    // 4. Pair LAN between A and B, edit in place again ("v2" -> "v3", rev=2), manually resend over
    //    LAN -> Desktop B MUST update to "v3", and stale "v1" (rev=0) over LAN MUST NOT overwrite!
    pair_on_lan(&desktop_a, &desktop_b).await;
    let v2_row = desktop_a
        .app
        .paste_dao()
        .get_loaded_paste_data(v1_id)
        .unwrap()
        .unwrap();
    let edit_v3 = desktop_a
        .app
        .paste_service()
        .update_paste_text_content(v1_id, "edited v3 via lan".into(), &v2_row.hash)
        .unwrap();
    assert_eq!(
        edit_v3,
        crosspaste_app::paste::content_editor::PasteEditOutcome::Updated
    );
    desktop_a
        .app
        .send_paste(v1_id, &desktop_b.id)
        .await
        .expect("manual LAN resend after edit must succeed");
    wait_until_labeled("b_updates_to_v3_via_lan", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&edit_uuid)
            .unwrap()
            .is_some_and(|p| {
                p.content_revision() == 2
                    && matches!(
                        p.paste_appear_item.as_ref(),
                        Some(PasteItem::Text(t)) if t.text == "edited v3 via lan"
                    )
            })
    })
    .await;

    // Simulate a late stale "v1" (rev=0) arriving via LAN ingest: must be suppressed so "v3"
    // (rev=2) is never overwritten!
    let guard_b = CloudRemoteIngestGuard::new(
        desktop_b.app.cloud_session().clone(),
        desktop_b.app.paste_dao().clone(),
        desktop_b.app.cloud_sync_store().clone(),
        None,
    );
    let ingest_b = Arc::new(
        RemotePasteIngest::minimal(
            desktop_b.app.paste_dao().clone(),
            desktop_b.app.sync_runtime_info_dao().clone(),
            2 * 1024 * 1024,
        )
        .with_guard(guard_b),
    );
    let stale_v1 = PasteData {
        id: 999,
        app_instance_id: desktop_a.id.clone(),
        remote: true,
        paste_type: PasteType::TEXT.code,
        source: Some("Editor".into()),
        size: v1_item.size(),
        hash: v1_hash,
        paste_appear_item: Some(v1_item),
        paste_state: paste_state::LOADED,
        paste_uuid: edit_uuid.clone(),
        ..PasteData::default()
    };
    let stale_res = ingest_b
        .ingest_live_non_file(
            stale_v1,
            RemoteOrigin::lan(&desktop_a.id, None),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(stale_res, None, "stale v1 delivery must be suppressed");
    let still_v3 = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&edit_uuid)
        .unwrap()
        .unwrap();
    assert_eq!(still_v3.id, b_v1_row.id, "LAN update must preserve row ID");
    assert_eq!(still_v3.content_revision(), 2);
    assert!(matches!(
        still_v3.paste_appear_item.as_ref(),
        Some(PasteItem::Text(t)) if t.text == "edited v3 via lan"
    ));
    assert_eq!(
        desktop_b
            .app
            .paste_tag_dao()
            .get_paste_tags(still_v3.id)
            .unwrap(),
        vec![tag_id],
        "LAN in-place update must preserve existing PasteTagEntity associations"
    );

    // 4b. Independent receiver-side edit of a remote paste forks away from sender's pasteUuid &
    //     revision counter: sender's rev=1 is NOT swallowed, and sender's rev=2 does NOT clobber
    //     receiver's locally edited copy!
    let fork_orig_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "shared orig".into(),
        None,
    ));
    let fork_orig_hash = fork_orig_item.hash().to_owned();
    let (a_fork_id, fork_uuid) =
        desktop_a.release_item(fork_orig_item, TargetSelection::AllEligible);
    wait_until_labeled("b_receives_fork_orig", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&fork_uuid)
            .unwrap()
            .is_some()
    })
    .await;
    let b_fork_orig = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data_by_uuid(&fork_uuid)
        .unwrap()
        .unwrap();
    assert_eq!(
        desktop_b
            .app
            .paste_service()
            .update_paste_text_content(
                b_fork_orig.id,
                "receiver local fork".into(),
                &b_fork_orig.hash
            )
            .unwrap(),
        crosspaste_app::paste::content_editor::PasteEditOutcome::Updated
    );
    let b_local_fork = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data(b_fork_orig.id)
        .unwrap()
        .unwrap();
    assert_ne!(
        b_local_fork.paste_uuid, fork_uuid,
        "editing a remote row on receiver must detach its pasteUuid from sender lineage"
    );
    assert_eq!(b_local_fork.content_revision(), 0);

    // Sender edits to rev=1 and resends -> receiver accepts sender rev=1 AND keeps local fork!
    assert_eq!(
        desktop_a
            .app
            .paste_service()
            .update_paste_text_content(a_fork_id, "sender rev 1".into(), &fork_orig_hash)
            .unwrap(),
        crosspaste_app::paste::content_editor::PasteEditOutcome::Updated
    );
    desktop_a
        .app
        .send_paste(a_fork_id, &desktop_b.id)
        .await
        .unwrap();
    wait_until_labeled("b_receives_sender_rev1", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&fork_uuid)
            .unwrap()
            .is_some_and(|p| {
                p.content_revision() == 1
                    && matches!(
                        p.paste_appear_item.as_ref(),
                        Some(PasteItem::Text(t)) if t.text == "sender rev 1"
                    )
            })
    })
    .await;

    // Sender edits to rev=2 and resends -> updates sender's row while preserving receiver's fork!
    let a_rev1 = desktop_a
        .app
        .paste_dao()
        .get_loaded_paste_data(a_fork_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        desktop_a
            .app
            .paste_service()
            .update_paste_text_content(a_fork_id, "sender rev 2".into(), &a_rev1.hash)
            .unwrap(),
        crosspaste_app::paste::content_editor::PasteEditOutcome::Updated
    );
    desktop_a
        .app
        .send_paste(a_fork_id, &desktop_b.id)
        .await
        .unwrap();
    wait_until_labeled("b_receives_sender_rev2", Duration::from_secs(6), || {
        desktop_b
            .app
            .paste_dao()
            .get_loaded_paste_data_by_uuid(&fork_uuid)
            .unwrap()
            .is_some_and(|p| {
                p.content_revision() == 2
                    && matches!(
                        p.paste_appear_item.as_ref(),
                        Some(PasteItem::Text(t)) if t.text == "sender rev 2"
                    )
            })
    })
    .await;
    let b_local_fork_after = desktop_b
        .app
        .paste_dao()
        .get_loaded_paste_data(b_fork_orig.id)
        .unwrap()
        .expect("receiver local fork must survive sender rev=1 and rev=2");
    assert!(matches!(
        b_local_fork_after.paste_appear_item.as_ref(),
        Some(PasteItem::Text(t)) if t.text == "receiver local fork"
    ));

    // 5. Offline cold-start recovery from a plain non-Tokio OS thread (matching macOS
    //    DispatchQueue / FFI network & wake callbacks): restart Desktop A while cloud is offline
    //    so restored session starts with `entitlement_resolved = false`, explicitly delete an item
    //    (staged in ProvisionalCloudDeleteStore), restore network, call `on_network_or_wake()`
    //    from a non-Tokio `std::thread::spawn` -> zero panic, entitlement resolves, cloud
    //    activates, and the staged delete propagates to server!
    let (dir_a, kp_a, state_a) = desktop_a.shutdown_preserving_dir().await;
    cloud.state.set_offline(true);
    let desktop_a_cold =
        TestDesktop::start_in_dir("desk-edit-a", dir_a, kp_a, state_a, &cloud.base_url, |_| {})
            .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let cold_snap = desktop_a_cold.app.cloud_session().current_snapshot();
    assert!(matches!(
        cold_snap.state,
        crosspaste_app::account::CloudSessionState::SignedIn { .. }
    ));
    assert!(!cold_snap.entitlement.entitlement_resolved);
    assert!(!cold_snap.entitlement.has_cloud());

    let deletes_before = cloud.state.delete_count();
    desktop_a_cold
        .app
        .paste_service()
        .delete_paste(v1_id)
        .unwrap();

    // Bring network back and trigger wake recovery from a plain OS thread outside Tokio.
    cloud.state.set_offline(false);
    let coordinator = desktop_a_cold.app.cloud_sync_coordinator().clone();
    std::thread::spawn(move || {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "wake test must execute outside any Tokio runtime"
        );
        coordinator.on_network_or_wake();
    })
    .join()
    .expect("on_network_or_wake must not panic outside Tokio runtime");
    desktop_a_cold.wait_cloud_connected().await;
    wait_until_labeled(
        "provisional_delete_promoted",
        Duration::from_secs(6),
        || cloud.state.delete_count() > deletes_before,
    )
    .await;
    wait_until_labeled(
        "b_deleted_after_cold_start_recovery",
        Duration::from_secs(6),
        || {
            desktop_b
                .app
                .paste_dao()
                .get_no_delete_paste_data_by_uuid(&edit_uuid)
                .unwrap()
                .is_none()
        },
    )
    .await;

    desktop_a_cold.shutdown().await;
    desktop_b.shutdown().await;
}
