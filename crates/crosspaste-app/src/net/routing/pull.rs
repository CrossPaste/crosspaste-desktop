//! Kotlin `PullRouting`'s HTTP endpoints for paste records and file chunks.

use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRequestParts, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PATH, PullFileRequest};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::{SourceIcon, SqlPasteDao};

use crate::config::PasteSyncConfig;
use crate::net::paste_client::{HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID};
use crate::net::plugin::encrypted_http_body::MAX_JSON_RESPONSE_PLAINTEXT_SIZE;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, receive_json, success_json,
};
use crate::net::tls::TransportContext;
use crate::sync::file_push_service::is_explicit_file_pull_granted;
use crate::sync::files_index::{CHUNK_SIZE, FilesIndex, validate_file_transfer_metadata};
use crate::sync::sync_manager::SyncManager;

const DEFAULT_BATCH_LIMIT: i64 = 10;
const MAX_BATCH_LIMIT: i64 = 50;

pub struct PullRouting {
    app_instance_id: String,
    paste_dao: Arc<SqlPasteDao>,
    sync_manager: Arc<SyncManager>,
    config: PasteSyncConfig,
    enable_encrypt_sync: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    batch_byte_budget: usize,
}

pub fn pull_routing(routing: Arc<PullRouting>) -> Router {
    Router::new()
        .route("/pull/pasteBatchById", get(paste_batch_by_id))
        .route("/pull/pasteBatch", get(paste_batch))
        .route("/pull/paste", get(latest_paste))
        .route(FILE_PULL_PATH, post(pull_file))
        .route(ICON_PULL_PATH, get(pull_icon))
        .with_state(routing)
}

/// Check the caller, target, and send permission before reading any paste data.
struct AuthorizedPull(String);

impl FromRequestParts<Arc<PullRouting>> for AuthorizedPull {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        routing: &Arc<PullRouting>,
    ) -> Result<Self, Self::Rejection> {
        let AppInstanceId(caller) = AppInstanceId::from_request_parts(parts, routing).await?;
        let target = parts
            .headers
            .get(HEADER_TARGET_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok());
        if target != Some(routing.app_instance_id.as_str()) {
            return Err(fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID));
        }
        let authenticated_tls = parts
            .extensions
            .get::<TransportContext>()
            .is_some_and(|ctx| ctx.authenticated_peer() == Some(caller.as_str()));
        if routing.require_encrypt_sync()
            && !authenticated_tls
            && parts.headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) != Some(b"1")
        {
            tracing::warn!(
                caller,
                "Rejected unencrypted pull request while enableEncryptSync is enabled"
            );
            return Err(fail_response(StandardErrorCode::DECRYPT_FAIL));
        }
        routing.check_sender(&caller).map_err(fail_response)?;
        Ok(Self(caller))
    }
}

async fn pull_icon(
    State(routing): State<Arc<PullRouting>>,
    AppInstanceId(caller): AppInstanceId,
    Path(source): Path<String>,
    headers: HeaderMap,
) -> Response {
    use StandardErrorCode as Code;

    // Kotlin PullClientApi sends no target header for an icon GET.
    if headers
        .get(HEADER_TARGET_APP_INSTANCE_ID)
        .is_some_and(|target| target.as_bytes() != routing.app_instance_id.as_bytes())
    {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    if let Err(code) = routing.check_sender(&caller) {
        return fail_response(code);
    }
    let Some(icon) = SourceIcon::new(
        routing.paste_dao.user_data_path_provider(),
        &routing.app_instance_id,
        &source,
    ) else {
        return fail_response(Code::NOT_FOUND_SOURCE);
    };
    match tokio::task::spawn_blocking(move || icon.read()).await {
        Ok(Ok(bytes)) => {
            ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response()
        }
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::InvalidData => fail_response_with(
            StatusCode::PAYLOAD_TOO_LARGE,
            Code::NOT_FOUND_ICON,
            "Icon size is outside the transfer limit",
        ),
        Ok(Err(error)) => {
            tracing::debug!(%source, %error, "Could not read source icon");
            fail_response(Code::NOT_FOUND_ICON)
        }
        Err(error) => {
            tracing::warn!(%error, "Source icon read worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

enum PullWindow {
    Latest,
    Recent { after_time: Option<i64>, limit: i64 },
    AfterId { after_id: i64, limit: i64 },
}

async fn paste_batch_by_id(
    State(routing): State<Arc<PullRouting>>,
    _: AuthorizedPull,
    uri: Uri,
) -> Response {
    let Some(after_id) = number_param(&uri, "afterId").filter(|&id| id >= 0) else {
        return (StatusCode::BAD_REQUEST, "Invalid afterId").into_response();
    };
    serve(
        routing,
        PullWindow::AfterId {
            after_id,
            limit: batch_limit(&uri),
        },
    )
    .await
}

async fn paste_batch(
    State(routing): State<Arc<PullRouting>>,
    _: AuthorizedPull,
    uri: Uri,
) -> Response {
    serve(
        routing,
        PullWindow::Recent {
            after_time: number_param(&uri, "createTime"),
            limit: batch_limit(&uri),
        },
    )
    .await
}

async fn latest_paste(State(routing): State<Arc<PullRouting>>, _: AuthorizedPull) -> Response {
    serve(routing, PullWindow::Latest).await
}

async fn pull_file(
    State(routing): State<Arc<PullRouting>>,
    AuthorizedPull(caller): AuthorizedPull,
    request: Request,
) -> Response {
    use StandardErrorCode as Code;

    let headers = request.headers().clone();
    let body = match receive_body(request).await {
        Ok(body) => body,
        Err(ReceiveError::DecryptFail) => return fail_response(Code::DECRYPT_FAIL),
        Err(ReceiveError::EncryptFail) => return fail_response(Code::ENCRYPT_FAIL),
        Err(ReceiveError::Unreadable) => return fail_response(Code::UNKNOWN_ERROR),
        Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                Code::INVALID_PARAMETER,
                "File pull request exceeds route limit",
            );
        }
    };
    let Some(request) = receive_json::<PullFileRequest>(&headers, &body) else {
        return fail_response(Code::INVALID_PARAMETER);
    };
    match tokio::task::spawn_blocking(move || routing.read_file_chunk(&caller, request)).await {
        Ok(Ok(bytes)) => {
            ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response()
        }
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::error!(%error, "File pull worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

fn number_param(uri: &Uri, key: &str) -> Option<i64> {
    form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| value.parse().ok())
}

fn batch_limit(uri: &Uri) -> i64 {
    number_param(uri, "limit")
        .unwrap_or(DEFAULT_BATCH_LIMIT)
        .clamp(1, MAX_BATCH_LIMIT)
}

async fn serve(routing: Arc<PullRouting>, window: PullWindow) -> Response {
    // SQLite and serialization of a batch can both take time on the request path.
    match tokio::task::spawn_blocking(move || routing.respond(window)).await {
        Ok(response) => response,
        Err(error) => {
            tracing::error!("Pull worker failed: {error}");
            fail_response(StandardErrorCode::UNKNOWN_ERROR)
        }
    }
}

impl PullRouting {
    pub fn new(
        app_instance_id: String,
        paste_dao: Arc<SqlPasteDao>,
        sync_manager: Arc<SyncManager>,
        config: PasteSyncConfig,
    ) -> Self {
        Self {
            app_instance_id,
            paste_dao,
            sync_manager,
            config,
            enable_encrypt_sync: false,
            config_manager: None,
            batch_byte_budget: MAX_JSON_RESPONSE_PLAINTEXT_SIZE as usize,
        }
    }

    pub fn with_encrypt_sync(mut self, enabled: bool) -> Self {
        self.enable_encrypt_sync = enabled;
        self
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    fn require_encrypt_sync(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_encrypt_sync, |m| {
                m.current().enable_encrypt_sync
            })
    }

    fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager
            .as_ref()
            .map_or_else(|| self.config.clone(), |m| m.current().paste_sync)
    }

    fn check_sender(&self, caller: &str) -> Result<(), StandardErrorCode> {
        let handler = self
            .sync_manager
            .get_sync_handler(caller)
            .ok_or(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID)?;
        if !handler.current_sync_runtime_info().allow_send {
            return Err(StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER);
        }
        Ok(())
    }

    fn read_file_chunk(
        &self,
        caller: &str,
        request: PullFileRequest,
    ) -> Result<Vec<u8>, StandardErrorCode> {
        use StandardErrorCode as Code;

        let PullFileRequest { id, chunk_index } = request;
        let paste = self
            .paste_dao
            .get_loaded_paste_data(id)
            .map_err(|error| {
                tracing::error!(id, %error, "Failed to read paste for file pull");
                Code::UNKNOWN_ERROR
            })?
            .filter(|paste| {
                paste.is_file_type()
                    && ((!paste.remote
                        && paste.app_instance_id == self.app_instance_id
                        && (paste.source.as_deref() != Some("MCP")
                            || is_explicit_file_pull_granted(
                                self.paste_dao.user_data_path_provider(),
                                caller,
                                paste.id,
                            )))
                        || (paste.remote
                            && is_explicit_file_pull_granted(
                                self.paste_dao.user_data_path_provider(),
                                caller,
                                paste.id,
                            )))
            })
            .ok_or(Code::NOT_FOUND_FILES_INDEX)?;
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Err(Code::SYNC_NOT_ALLOW_SEND_BY_APP);
        }
        let unavailable = |error: std::io::Error| {
            tracing::debug!(id, chunk_index, %error, "File pull source is unavailable");
            Code::NOT_FOUND_FILES_INDEX
        };
        let chunk_index = usize::try_from(chunk_index).map_err(|_| Code::OUT_RANGE_CHUNK_INDEX)?;
        let size = validate_file_transfer_metadata(&paste).map_err(unavailable)?;
        let index = FilesIndex::for_send(
            &paste,
            self.paste_dao.user_data_path_provider(),
            CHUNK_SIZE,
            size,
        )
        .map_err(unavailable)?;
        index
            .chunks
            .get(chunk_index)
            .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?
            .read()
            .map_err(unavailable)
    }

    fn respond(&self, window: PullWindow) -> Response {
        let pastes = match window {
            PullWindow::Latest => self.paste_dao.get_recent_paste_data(None, 1),
            PullWindow::Recent { after_time, limit } => {
                self.paste_dao.get_recent_paste_data(after_time, limit)
            }
            PullWindow::AfterId { after_id, limit } => self
                .paste_dao
                .get_recent_paste_data_after_id(after_id, limit),
        };
        let pastes = match pastes {
            Ok(pastes) => pastes,
            Err(error) => {
                tracing::error!("Failed to read pastes for pull: {error}");
                return fail_response(StandardErrorCode::UNKNOWN_ERROR);
            }
        };
        // Kotlin applies the sender's sync policy after selecting the recent window.
        // Local-only MCP items (`source == "MCP"`) are never shared with peers.
        let mut allowed = pastes.iter().filter(|paste| {
            paste.source.as_deref() != Some("MCP")
                && self.live_paste_sync_config().allows_paste(paste)
        });
        if matches!(window, PullWindow::Latest) {
            return match allowed.next() {
                Some(paste) => success_json(paste),
                None => fail_response(StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA),
            };
        }
        match encode_batch(allowed, self.batch_byte_budget) {
            Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
            Err(error) => {
                tracing::error!("Failed to encode paste batch: {error}");
                fail_response(StandardErrorCode::UNKNOWN_ERROR)
            }
        }
    }
}

/// Keep the newest prefix that fits in the UTF-8 JSON budget. Kotlin always retains the
/// first eligible item so a batch has the same single-item capacity as `/pull/paste`.
fn encode_batch<'a>(
    pastes: impl Iterator<Item = &'a PasteData>,
    max_bytes: usize,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut body = vec![b'['];
    for paste in pastes {
        let item = serde_json::to_vec(paste)?;
        if body.len() > 1 {
            // Count the comma and closing bracket before adding the next item.
            if body.len() + item.len() + 2 > max_bytes {
                break;
            }
            body.push(b',');
        }
        body.extend(item);
    }
    body.push(b']');
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use axum::body::{Body, Bytes, to_bytes};
    use axum::middleware;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_core::paste::{
        FileInfoTree, FilesPasteItem, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_storage::Database;
    use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
    use crosspaste_storage::sync::sync_state;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::pull::PullClientApi;
    use crate::net::paste_client::{
        DEFAULT_TIMEOUT, HEADER_APP_INSTANCE_ID, HEADER_SECURE, PasteClient, Target,
    };
    use crate::net::plugin::server_encryption::server_encryption;
    use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

    const LOCAL: &str = "desktop";
    const CALLER: &str = "phone";

    struct Fixture {
        desktop: Device,
        routing: Arc<PullRouting>,
        router: Router,
        _storage: TempDir,
    }

    impl Fixture {
        async fn new(config: PasteSyncConfig) -> Self {
            Self::with_batch_byte_budget(config, MAX_JSON_RESPONSE_PLAINTEXT_SIZE as usize).await
        }

        async fn with_batch_byte_budget(config: PasteSyncConfig, batch_byte_budget: usize) -> Self {
            let desktop = Device::new(LOCAL);
            desktop.know_as(CALLER, 1, Vec::new(), sync_state::DISCONNECTED, None);
            let manager = desktop.sync_manager();
            manager.start();
            wait_until(|| manager.get_sync_handler(CALLER).is_some()).await;
            let storage = tempfile::tempdir().unwrap();
            let routing = Arc::new(PullRouting {
                app_instance_id: LOCAL.into(),
                paste_dao: Arc::new(SqlPasteDao::new(
                    desktop.app_info.clone(),
                    Arc::new(Database::open_in_memory().unwrap()),
                    Arc::new(UserDataPathProvider::new(storage.path().into())),
                )),
                sync_manager: manager,
                config,
                enable_encrypt_sync: false,
                config_manager: None,
                batch_byte_budget,
            });
            let router = pull_routing(routing.clone()).layer(middleware::from_fn_with_state(
                desktop.secure_store.clone(),
                server_encryption,
            ));
            Self {
                desktop,
                routing,
                router,
                _storage: storage,
            }
        }

        fn insert(&self, paste: PasteData) -> i64 {
            self.routing
                .paste_dao
                .create_paste_data(&paste, None)
                .unwrap()
        }

        async fn request(
            &self,
            path: &str,
            caller: Option<&str>,
            target: Option<&str>,
        ) -> (StatusCode, Bytes) {
            let mut request = Request::get(path);
            if let Some(caller) = caller {
                request = request.header(HEADER_APP_INSTANCE_ID, caller);
            }
            if let Some(target) = target {
                request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target);
            }
            self.call(request.body(Body::empty()).unwrap()).await
        }

        async fn call(&self, request: Request) -> (StatusCode, Bytes) {
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            (
                status,
                to_bytes(response.into_body(), usize::MAX).await.unwrap(),
            )
        }

        async fn file_chunk(&self, id: i64, chunk_index: i32) -> (StatusCode, Bytes) {
            self.call(file_request(&PullFileRequest { id, chunk_index }))
                .await
        }

        fn source_files(&self, files: &[(&str, &[u8])], image: bool) -> PasteData {
            let file_type = if image {
                AppFileType::Image
            } else {
                AppFileType::File
            };
            let root = self
                .routing
                .paste_dao
                .user_data_path_provider()
                .resolve(file_type);
            fs::create_dir_all(root.join("desktop/2026-11-14/1")).unwrap();
            for (name, bytes) in files {
                fs::write(root.join("desktop/2026-11-14/1").join(name), bytes).unwrap();
            }
            let files = create::files(
                Vec::new(),
                None,
                files
                    .iter()
                    .map(|(name, _)| format!("desktop/2026-11-14/1/{name}"))
                    .collect(),
                files
                    .iter()
                    .map(|(name, bytes)| {
                        (
                            (*name).into(),
                            FileInfoTree::File {
                                size: bytes.len() as i64,
                                hash: (*name).into(),
                            },
                        )
                    })
                    .collect(),
                None,
            );
            let size = files.size;
            let (kind, item) = if image {
                (PasteType::IMAGE, PasteItem::Images(files))
            } else {
                (PasteType::FILE, PasteItem::Files(files))
            };
            PasteData {
                paste_type: kind.code,
                size,
                paste_appear_item: Some(item),
                ..paste("file pull")
            }
        }

        async fn get(&self, path: &str) -> (StatusCode, Bytes) {
            self.request(path, Some(CALLER), Some(LOCAL)).await
        }

        async fn batch(&self, path: &str) -> Vec<i64> {
            let (status, body) = self.get(path).await;
            assert_eq!(status, StatusCode::OK, "{body:?}");
            serde_json::from_slice::<Vec<PasteData>>(&body)
                .unwrap()
                .into_iter()
                .map(|paste| paste.id)
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.routing.sync_manager.stop();
        }
    }

    fn paste(source: &str) -> PasteData {
        PasteData {
            app_instance_id: LOCAL.into(),
            source: Some(source.into()),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    fn assert_failure((status, body): (StatusCode, Bytes), expected: StandardErrorCode) {
        assert_eq!(status, fail_response(expected).status(), "{body:?}");
        let failure = serde_json::from_slice::<FailResponse>(&body).unwrap();
        assert_eq!(failure.error_code, expected.code());
    }

    fn file_request(request: &PullFileRequest) -> Request {
        Request::post(FILE_PULL_PATH)
            .header(HEADER_APP_INSTANCE_ID, CALLER)
            .header(HEADER_TARGET_APP_INSTANCE_ID, LOCAL)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(request).unwrap()))
            .unwrap()
    }

    #[tokio::test]
    async fn icon_pull_serves_local_icons_with_kotlin_headers_and_binary_encryption() {
        use StandardErrorCode as Code;
        use crosspaste_core::paste::file_transfer_limits::MAX_ICON_SIZE;

        let f = Fixture::new(PasteSyncConfig::default()).await;
        let paths = f.routing.paste_dao.user_data_path_provider();
        let source = "App % é";
        let url_path = "/pull/icon/App%20%25%20%C3%A9";
        let bytes: Vec<_> = (0..MAX_ICON_SIZE as usize)
            .map(|i| (i % 251) as u8)
            .collect();
        SourceIcon::new(paths, LOCAL, source)
            .unwrap()
            .store(&bytes)
            .unwrap();
        SourceIcon::new(paths, CALLER, "remote")
            .unwrap()
            .store(b"remote cache")
            .unwrap();
        for (caller, target, code) in [
            (None, None, Code::NOT_FOUND_APP_INSTANCE_ID),
            (Some("stranger"), None, Code::NOT_FOUND_APP_INSTANCE_ID),
            (Some(CALLER), Some("wrong"), Code::NOT_MATCH_APP_INSTANCE_ID),
        ] {
            assert_failure(f.request(url_path, caller, target).await, code);
        }
        assert_failure(
            f.request("/pull/icon/bad%2Fsource", Some(CALLER), None)
                .await,
            Code::NOT_FOUND_SOURCE,
        );
        assert_failure(
            f.request("/pull/icon/remote", Some(CALLER), None).await,
            Code::NOT_FOUND_ICON,
        );
        let (status, plain) = f.request(url_path, Some(CALLER), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(plain, bytes);

        let phone = Device::new(CALLER);
        f.desktop.pair(&phone);
        let server = serve(f.router.clone()).await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        let client = Arc::new(PasteClient::new(CALLER.into(), phone.secure_store.clone()));
        for secure in [false, true] {
            let pull = PullClientApi::new(client.clone(), secure);
            assert_eq!(
                pull.pull_icon(source, LOCAL, &address).await.unwrap(),
                bytes
            );
        }
        let too_large = paths
            .resolve(AppFileType::Icon)
            .join(LOCAL)
            .join("large.png");
        fs::File::create(too_large)
            .unwrap()
            .set_len(MAX_ICON_SIZE as u64 + 1)
            .unwrap();
        assert_eq!(
            f.get("/pull/icon/large").await.0,
            StatusCode::PAYLOAD_TOO_LARGE
        );

        let handler = f.routing.sync_manager.get_sync_handler(CALLER).unwrap();
        f.desktop
            .dao
            .update_allow_send(&crosspaste_storage::sync::SyncRuntimeInfo {
                allow_send: false,
                ..f.desktop.stored(CALLER)
            })
            .unwrap();
        wait_until(|| !handler.current_sync_runtime_info().allow_send).await;
        assert_failure(
            f.request(url_path, Some(CALLER), None).await,
            Code::SYNC_NOT_ALLOW_SEND_BY_USER,
        );
    }

    #[tokio::test]
    async fn file_pull_serves_kotlin_chunk_order_in_plain_and_encrypted_responses() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let first = vec![17; CHUNK_SIZE - 2];
        let last: Vec<_> = (0..37).collect();
        let id = f.insert(f.source_files(&[("z.bin", &first), ("a.bin", &last)], false));
        let expected = [first, last].concat();
        let phone = Device::new(CALLER);
        f.desktop.pair(&phone);
        let server = serve(f.router.clone()).await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        let client = PasteClient::new(CALLER.into(), phone.secure_store.clone());
        for secure in [false, true] {
            // Request the short final chunk first. The first chunk crosses a file boundary.
            for chunk_index in [1, 0] {
                let response = client
                    .post(
                        &PullFileRequest { id, chunk_index },
                        Some(Target {
                            app_instance_id: LOCAL,
                            secure,
                        }),
                        &address.url("pull/file"),
                        DEFAULT_TIMEOUT,
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status, StatusCode::OK);
                assert_eq!(
                    response.headers[header::CONTENT_TYPE],
                    "application/octet-stream"
                );
                let offset = chunk_index as usize * CHUNK_SIZE;
                assert_eq!(
                    response.body,
                    expected[offset..(offset + CHUNK_SIZE).min(expected.len())]
                );
            }
        }
        for chunk_index in [-1, 2, i32::MAX] {
            assert_failure(
                f.file_chunk(id, chunk_index).await,
                StandardErrorCode::OUT_RANGE_CHUNK_INDEX,
            );
        }
    }

    #[tokio::test]
    async fn file_pull_checks_caller_target_and_send_permission_before_reading_body() {
        use StandardErrorCode as Code;

        let f = Fixture::new(PasteSyncConfig::default()).await;
        let oversized = || {
            Request::post(FILE_PULL_PATH)
                .body(Body::from(vec![0; 2048]))
                .unwrap()
        };
        assert_failure(f.call(oversized()).await, Code::NOT_FOUND_APP_INSTANCE_ID);
        for (caller, target, code) in [
            (CALLER, "wrong", Code::NOT_MATCH_APP_INSTANCE_ID),
            ("unknown", LOCAL, Code::NOT_FOUND_APP_INSTANCE_ID),
        ] {
            let mut request = oversized();
            request
                .headers_mut()
                .insert(HEADER_APP_INSTANCE_ID, caller.parse().unwrap());
            request
                .headers_mut()
                .insert(HEADER_TARGET_APP_INSTANCE_ID, target.parse().unwrap());
            request
                .headers_mut()
                .insert(HEADER_SECURE, "1".parse().unwrap());
            assert_failure(f.call(request).await, code);
        }
        let mut request = oversized();
        request
            .headers_mut()
            .insert(HEADER_APP_INSTANCE_ID, CALLER.parse().unwrap());
        request
            .headers_mut()
            .insert(HEADER_TARGET_APP_INSTANCE_ID, LOCAL.parse().unwrap());
        assert_eq!(f.call(request).await.0, StatusCode::PAYLOAD_TOO_LARGE);
        let handler = f.routing.sync_manager.get_sync_handler(CALLER).unwrap();
        f.desktop
            .dao
            .update_allow_send(&crosspaste_storage::sync::SyncRuntimeInfo {
                allow_send: false,
                ..handler.current_sync_runtime_info()
            })
            .unwrap();
        wait_until(|| !handler.current_sync_runtime_info().allow_send).await;
        let mut request = file_request(&PullFileRequest {
            id: 1,
            chunk_index: 0,
        });
        request
            .headers_mut()
            .insert(HEADER_SECURE, "1".parse().unwrap());
        assert_failure(f.call(request).await, Code::SYNC_NOT_ALLOW_SEND_BY_USER);
    }

    #[tokio::test]
    async fn file_pull_requires_loaded_local_file_pastes_and_available_safe_sources() {
        use StandardErrorCode as Code;

        let f = Fixture::new(PasteSyncConfig::default()).await;
        let source = f.source_files(&[("file.bin", b"data")], false);
        for id in [
            i64::MAX,
            f.insert(paste("non-file")),
            f.insert(PasteData {
                remote: true,
                ..source.clone()
            }),
            f.insert(PasteData {
                app_instance_id: CALLER.into(),
                ..source.clone()
            }),
            f.insert(PasteData {
                paste_state: paste_state::LOADING,
                ..source.clone()
            }),
            f.insert(PasteData {
                paste_state: paste_state::DELETED,
                ..source.clone()
            }),
        ] {
            assert_failure(f.file_chunk(id, 0).await, Code::NOT_FOUND_FILES_INDEX);
        }
        let Some(PasteItem::Files(files)) = source.paste_appear_item.clone() else {
            unreachable!()
        };
        for path in [
            "desktop/../desktop/2026-11-14/1/file.bin",
            "/desktop/2026-11-14/1/file.bin",
        ] {
            let item = FilesPasteItem {
                relative_path_list: vec![path.into()],
                ..files.clone()
            };
            let id = f.insert(PasteData {
                paste_appear_item: Some(PasteItem::Files(item)),
                ..source.clone()
            });
            assert_failure(f.file_chunk(id, 0).await, Code::NOT_FOUND_FILES_INDEX);
        }

        let id = f.insert(source);
        let path = f
            .routing
            .paste_dao
            .user_data_path_provider()
            .resolve(AppFileType::File)
            .join(&files.relative_path_list[0]);
        fs::write(&path, b"changed size").unwrap();
        assert_failure(f.file_chunk(id, 0).await, Code::NOT_FOUND_FILES_INDEX);
        fs::remove_file(&path).unwrap();
        assert_failure(f.file_chunk(id, 0).await, Code::NOT_FOUND_FILES_INDEX);
        #[cfg(unix)]
        {
            let outside = f._storage.path().join("outside.bin");
            fs::write(&outside, b"data").unwrap();
            std::os::unix::fs::symlink(outside, path).unwrap();
            assert_failure(f.file_chunk(id, 0).await, Code::NOT_FOUND_FILES_INDEX);
        }
    }

    #[tokio::test]
    async fn direct_file_pull_enforces_type_and_file_size_policy() {
        use StandardErrorCode as Code;

        let config = PasteSyncConfig {
            enable_sync_image: false,
            max_sync_file_size: 1,
            ..PasteSyncConfig::default()
        };
        let f = Fixture::new(config.clone()).await;
        let image = f.insert(f.source_files(&[("image.png", b"image")], true));
        assert_failure(
            f.file_chunk(image, 0).await,
            Code::SYNC_NOT_ALLOW_SEND_BY_APP,
        );
        let bytes = vec![41; CHUNK_SIZE];
        let file = f.insert(f.source_files(&[("file.bin", &bytes)], false));
        assert_failure(
            f.file_chunk(file, 0).await,
            Code::SYNC_NOT_ALLOW_SEND_BY_APP,
        );
        let f = Fixture::new(PasteSyncConfig {
            enable_sync_image: true,
            enabled_sync_file_size_limit: false,
            ..config
        })
        .await;
        let image = f.insert(f.source_files(&[("image.png", b"image")], true));
        let file = f.insert(f.source_files(&[("file.bin", &bytes)], false));
        assert_eq!(
            f.file_chunk(image, 0).await,
            (StatusCode::OK, Bytes::from_static(b"image"))
        );
        assert_eq!(
            f.file_chunk(file, 0).await,
            (StatusCode::OK, Bytes::from(bytes))
        );
    }

    #[tokio::test]
    async fn recent_windows_use_distinct_cursors_and_only_serve_loaded_local_pastes() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let ids: Vec<_> = (1..=60)
            .map(|time| {
                f.insert(PasteData {
                    create_time: time,
                    ..paste("local")
                })
            })
            .collect();
        let newest = f.insert(PasteData {
            create_time: 1,
            ..paste("new id, old time")
        });
        f.insert(PasteData {
            app_instance_id: CALLER.into(),
            remote: true,
            ..paste("remote")
        });
        f.insert(PasteData {
            paste_state: paste_state::LOADING,
            ..paste("loading")
        });
        f.insert(PasteData {
            paste_state: paste_state::DELETED,
            ..paste("deleted")
        });

        let by_id: Vec<_> = std::iter::once(newest)
            .chain(ids.iter().rev().copied())
            .collect();
        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0&limit=100").await,
            by_id[..50]
        );
        assert_eq!(
            f.batch(&format!("/pull/pasteBatchById?afterId={}", ids[54]))
                .await,
            by_id[..6]
        );
        assert!(
            f.batch(&format!("/pull/pasteBatchById?afterId={newest}"))
                .await
                .is_empty()
        );
        assert_eq!(
            f.batch("/pull/pasteBatch?createTime=%35%35").await,
            by_id[1..6]
        );
        assert_eq!(f.batch("/pull/pasteBatch").await, by_id[..10]);
        assert_eq!(
            f.batch("/pull/pasteBatch?createTime=invalid&limit=invalid")
                .await,
            by_id[..10]
        );
        assert_eq!(f.batch("/pull/pasteBatch?limit=0").await, [newest]);

        let (status, body) = f.get("/pull/paste").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<PasteData>(&body).unwrap().id,
            newest
        );
        for query in [
            "",
            "?afterId=-1",
            "?afterId=invalid",
            "?afterId=9223372036854775808",
        ] {
            let (status, body) = f.get(&format!("/pull/pasteBatchById{query}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body, "Invalid afterId");
        }
    }

    #[tokio::test]
    async fn every_paste_route_checks_caller_target_and_send_permission() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let not_found = StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID;
        let paths = [
            "/pull/pasteBatchById?afterId=0",
            "/pull/pasteBatch",
            "/pull/paste",
        ];
        for path in paths {
            assert_failure(f.request(path, None, Some(LOCAL)).await, not_found);
            assert_failure(
                f.request(path, Some("unknown"), Some(LOCAL)).await,
                not_found,
            );
            for wrong_target in [None, Some("other")] {
                assert_failure(
                    f.request(path, Some("unknown"), wrong_target).await,
                    StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
                );
            }
        }
        assert_failure(
            f.get("/pull/paste").await,
            StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA,
        );

        let handler = f.routing.sync_manager.get_sync_handler(CALLER).unwrap();
        f.desktop
            .dao
            .update_allow_send(&crosspaste_storage::sync::SyncRuntimeInfo {
                allow_send: false,
                ..handler.current_sync_runtime_info()
            })
            .unwrap();
        wait_until(|| !handler.current_sync_runtime_info().allow_send).await;
        for path in paths {
            assert_failure(
                f.get(path).await,
                StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
            );
        }
        assert_failure(
            f.get("/pull/pasteBatchById?afterId=invalid").await,
            StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
        );
    }

    #[tokio::test]
    async fn batch_policy_filters_the_selected_window_and_applies_to_legacy_single_pull() {
        let f = Fixture::new(PasteSyncConfig {
            enable_sync_url: false,
            max_sync_file_size: 1,
            ..PasteSyncConfig::default()
        })
        .await;
        let file = |size| FilesPasteItem {
            identifiers: Vec::new(),
            count: 0,
            hash: String::new(),
            size,
            base_path: None,
            file_info_tree_map: Default::default(),
            relative_path_list: Vec::new(),
            extra_info: None,
        };
        let small = f.insert(PasteData {
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(file(1024 * 1024 - 1))),
            ..paste("small file")
        });
        let text = f.insert(paste("text"));
        f.insert(PasteData {
            paste_type: PasteType::URL.code,
            ..paste("disabled URL")
        });
        let mut large = paste("text with a large attachment");
        large
            .paste_collection
            .paste_items
            .push(PasteItem::Images(file(1024 * 1024)));
        f.insert(large.clone());

        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0").await,
            [text, small]
        );
        assert_eq!(f.batch("/pull/pasteBatch").await, [text, small]);
        assert!(
            f.batch("/pull/pasteBatchById?afterId=0&limit=2")
                .await
                .is_empty()
        );
        assert_failure(
            f.get("/pull/paste").await,
            StandardErrorCode::SYNC_PASTE_NOT_FOUND_DATA,
        );

        let unlimited = Fixture::new(PasteSyncConfig {
            enabled_sync_file_size_limit: false,
            ..f.routing.config.clone()
        })
        .await;
        let large_id = unlimited.insert(large);
        assert_eq!(
            unlimited.batch("/pull/pasteBatchById?afterId=0").await,
            [large_id]
        );
        assert_eq!(unlimited.batch("/pull/pasteBatch").await, [large_id]);
    }

    #[test]
    fn byte_budget_keeps_the_newest_utf8_prefix_including_one_oversized_first_item() {
        let pastes = [paste("first"), paste(&"大".repeat(100)), paste("third")];
        let first_two = serde_json::to_vec(&pastes[..2]).unwrap();
        assert_eq!(
            encode_batch(pastes.iter(), first_two.len()).unwrap(),
            first_two
        );
        let first = serde_json::to_vec(&pastes[..1]).unwrap();
        assert_eq!(
            encode_batch(pastes.iter(), first_two.len() - 1).unwrap(),
            first
        );
        assert_eq!(encode_batch(pastes.iter(), 2).unwrap(), first);
        assert_eq!(encode_batch(pastes[..0].iter(), 2).unwrap(), b"[]");
    }

    #[tokio::test]
    async fn both_batch_routes_trim_to_the_same_byte_budget() {
        let f = Fixture::with_batch_byte_budget(PasteSyncConfig::default(), 512).await;
        f.insert(paste("old enough to fit on its own"));
        f.insert(paste(&"大".repeat(200)));
        let newest = f.insert(paste("newest"));

        for path in ["/pull/pasteBatchById?afterId=0", "/pull/pasteBatch"] {
            let (status, body) = f.get(path).await;
            assert_eq!(status, StatusCode::OK);
            assert!(body.len() <= 512);
            let pastes: Vec<PasteData> = serde_json::from_slice(&body).unwrap();
            assert_eq!(pastes.len(), 1);
            assert_eq!(pastes[0].id, newest);
        }
    }

    #[tokio::test]
    async fn paste_client_decrypts_all_three_response_shapes() {
        let f = Fixture::new(PasteSyncConfig::default()).await;
        let phone = Device::new(CALLER);
        f.desktop.pair(&phone);
        let id = f.insert(paste("encrypted paste"));
        let server = serve(f.router.clone()).await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        let client = PasteClient::new(CALLER.into(), phone.secure_store.clone());
        let target = Some(Target {
            app_instance_id: LOCAL,
            secure: true,
        });
        for path in [
            "pull/pasteBatchById?afterId=0",
            "pull/pasteBatch",
            "pull/paste",
        ] {
            let response = client
                .get(target, &address.url(path), DEFAULT_TIMEOUT)
                .await
                .unwrap();
            assert_eq!(response.status, StatusCode::OK);
            if path == "pull/paste" {
                assert_eq!(
                    serde_json::from_slice::<PasteData>(&response.body)
                        .unwrap()
                        .id,
                    id
                );
            } else {
                let batch = serde_json::from_slice::<Vec<PasteData>>(&response.body).unwrap();
                assert_eq!(batch.len(), 1);
                assert_eq!(batch[0].id, id);
            }
        }
    }

    #[tokio::test]
    async fn mcp_items_are_excluded_from_pull_routes_and_file_chunks() {
        use crate::sync::file_push_service::grant_explicit_file_pull;
        use crosspaste_core::paste::FileInfoTree;

        let f = Fixture::new(PasteSyncConfig::default()).await;
        let regular_id = f.insert(paste("regular local paste"));
        let mcp_text_id = f.insert(PasteData {
            source: Some("MCP".to_string()),
            ..paste("local-only mcp text")
        });
        let source_dir = tempfile::tempdir().unwrap();
        let mcp_payload = b"explicitly-sent-mcp-file";
        std::fs::write(source_dir.path().join("mcp.bin"), mcp_payload).unwrap();
        let mcp_files = create::files(
            Vec::new(),
            Some(source_dir.path().to_str().unwrap().into()),
            vec!["mcp.bin".into()],
            [(
                "mcp.bin".into(),
                FileInfoTree::File {
                    size: mcp_payload.len() as i64,
                    hash: "mcp.bin".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let mcp_file_id = f.insert(PasteData {
            source: Some("MCP".to_string()),
            paste_type: PasteType::FILE.code,
            size: mcp_files.size,
            hash: mcp_files.hash.clone(),
            paste_appear_item: Some(PasteItem::Files(mcp_files)),
            ..paste("local-only mcp file")
        });
        assert_ne!(mcp_text_id, regular_id);
        assert_ne!(mcp_file_id, regular_id);

        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0").await,
            [regular_id]
        );
        assert_eq!(f.batch("/pull/pasteBatch").await, [regular_id]);

        let (status, body) = f.get("/pull/paste").await;
        assert_eq!(status, StatusCode::OK);
        let latest: PasteData = serde_json::from_slice(&body).unwrap();
        assert_eq!(latest.id, regular_id);

        // Without an explicit grant, file chunk pull is denied.
        assert_eq!(
            f.routing
                .read_file_chunk(
                    CALLER,
                    PullFileRequest {
                        id: mcp_file_id,
                        chunk_index: 0,
                    },
                )
                .unwrap_err(),
            StandardErrorCode::NOT_FOUND_FILES_INDEX
        );

        // A grant for a different peer must NOT authorize CALLER.
        grant_explicit_file_pull(
            f.routing.paste_dao.user_data_path_provider(),
            "other-peer",
            mcp_file_id,
        )
        .unwrap();
        assert_eq!(
            f.routing
                .read_file_chunk(
                    CALLER,
                    PullFileRequest {
                        id: mcp_file_id,
                        chunk_index: 0,
                    },
                )
                .unwrap_err(),
            StandardErrorCode::NOT_FOUND_FILES_INDEX
        );

        // Once explicitly granted for CALLER, chunk pull succeeds while history pull stays closed.
        grant_explicit_file_pull(
            f.routing.paste_dao.user_data_path_provider(),
            CALLER,
            mcp_file_id,
        )
        .unwrap();
        assert_eq!(
            f.routing
                .read_file_chunk(
                    CALLER,
                    PullFileRequest {
                        id: mcp_file_id,
                        chunk_index: 0,
                    },
                )
                .unwrap(),
            mcp_payload
        );
        assert_eq!(
            f.batch("/pull/pasteBatchById?afterId=0").await,
            [regular_id]
        );
    }

    #[tokio::test]
    async fn encrypted_pull_enforcement_rejects_plaintext_and_client_retries_and_caches() {
        use crate::net::HostAndPort;
        use crate::net::client_api::pull::PullClientApi;
        use crate::net::paste_client::PasteClient;
        use crate::net::server::PasteServer;
        use crosspaste_core::paste::create;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server_dev = Device::new(LOCAL);
        let client_dev = Device::new(CALLER);
        server_dev.pair(&client_dev);
        server_dev.know_as(CALLER, 1, Vec::new(), sync_state::CONNECTED, None);
        let manager = server_dev.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(CALLER).is_some()).await;

        let storage = tempfile::tempdir().unwrap();
        let dao = Arc::new(SqlPasteDao::new(
            server_dev.app_info.clone(),
            Arc::new(Database::open_in_memory().unwrap()),
            Arc::new(UserDataPathProvider::new(storage.path().into())),
        ));
        let text_id = dao
            .create_paste_data(&paste("secret text"), Some(paste_state::LOADED))
            .unwrap();
        let file_bytes = b"encrypted-pull-file-payload".to_vec();
        std::fs::write(storage.path().join("secret.bin"), &file_bytes).unwrap();
        let file_item = create::files(
            Vec::new(),
            Some(storage.path().to_str().unwrap().into()),
            vec!["secret.bin".into()],
            [(
                "secret.bin".into(),
                crosspaste_core::paste::FileInfoTree::File {
                    size: file_bytes.len() as i64,
                    hash: "secret-hash".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let file_id = dao
            .create_paste_data(
                &PasteData {
                    paste_type: crosspaste_core::paste::PasteType::FILE.code,
                    size: file_item.size,
                    hash: file_item.hash.clone(),
                    paste_appear_item: Some(PasteItem::Files(file_item)),
                    ..paste("secret file")
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        let plaintext_hits = Arc::new(AtomicUsize::new(0));
        let plaintext_hits_counter = plaintext_hits.clone();
        let routing = Arc::new(
            PullRouting::new(
                LOCAL.into(),
                dao,
                manager.clone(),
                PasteSyncConfig::default(),
            )
            .with_encrypt_sync(true),
        );
        let router = pull_routing(routing)
            .layer(middleware::from_fn_with_state(
                server_dev.secure_store.clone(),
                server_encryption,
            ))
            .layer(middleware::from_fn(
                move |req: Request, next: axum::middleware::Next| {
                    let hits = plaintext_hits_counter.clone();
                    async move {
                        if req.headers().get(HEADER_SECURE).is_none() {
                            hits.fetch_add(1, Ordering::SeqCst);
                        }
                        next.run(req).await
                    }
                },
            ));
        let server = PasteServer::new(0, router, tokio::sync::watch::channel(0).0);
        let port = server.start().await.unwrap();
        let addr = HostAndPort::new("127.0.0.1", port);

        // Unencrypted direct requests to all 4 routes are rejected with DECRYPT_FAIL.
        let plain_http = reqwest::Client::builder().no_proxy().build().unwrap();
        for path in [
            "pull/pasteBatch?limit=10",
            "pull/pasteBatchById?afterId=0&limit=10",
            "pull/paste",
        ] {
            let resp = plain_http
                .get(addr.url(path))
                .header(HEADER_APP_INSTANCE_ID, CALLER)
                .header(HEADER_TARGET_APP_INSTANCE_ID, LOCAL)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
            let fail: crosspaste_core::net::fail::FailResponse = resp.json().await.unwrap();
            assert_eq!(fail.error_code, StandardErrorCode::DECRYPT_FAIL.code());
        }

        // PullClientApi with local encrypt_sync = false transparently retries with encryption on
        // DECRYPT_FAIL, caches the peer, and skips plaintext on subsequent pulls/file chunks.
        plaintext_hits.store(0, Ordering::SeqCst);
        let paste_client = Arc::new(PasteClient::new(
            CALLER.into(),
            client_dev.secure_store.clone(),
        ));
        let pull_client = PullClientApi::new(paste_client, false);

        let batch = pull_client
            .pull_paste_batch(LOCAL, &addr, Some(0), 10)
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().any(|p| p.id == text_id));
        assert!(batch.iter().any(|p| p.id == file_id));
        assert_eq!(
            plaintext_hits.load(Ordering::SeqCst),
            1,
            "first pull tries plaintext once then retries encrypted"
        );

        // Subsequent file chunk pull goes straight to encrypted (no extra plaintext round-trip).
        let chunk = pull_client
            .pull_file_chunk(
                &PullFileRequest {
                    id: file_id,
                    chunk_index: 0,
                },
                LOCAL,
                &addr,
                file_bytes.len(),
            )
            .await
            .unwrap();
        assert_eq!(chunk, file_bytes);
        assert_eq!(
            plaintext_hits.load(Ordering::SeqCst),
            1,
            "cached encrypted peer must skip plaintext round-trip on subsequent pulls"
        );

        server.stop().await;
        manager.stop();
    }
}
