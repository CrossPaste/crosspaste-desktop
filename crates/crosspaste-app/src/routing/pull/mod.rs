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
                m.current().sync.enable_encrypt_sync
            })
    }

    fn live_paste_sync_config(&self) -> PasteSyncConfig {
        self.config_manager.as_ref().map_or_else(
            || self.config.clone(),
            |m| m.current().sync.paste_sync_policy(),
        )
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
            .filter(|paste| paste.is_file_type())
            .ok_or(Code::NOT_FOUND_FILES_INDEX)?;
        let is_local_owned = !paste.remote && paste.app_instance_id == self.app_instance_id;
        if !is_local_owned && !paste.remote {
            return Err(Code::NOT_FOUND_FILES_INDEX);
        }
        let explicitly_granted = is_explicit_file_pull_granted(
            self.paste_dao.user_data_path_provider(),
            caller,
            paste.id,
        );
        let authorized = if is_local_owned {
            paste.source.as_deref() != Some("MCP") || explicitly_granted
        } else {
            explicitly_granted
        };
        if !authorized {
            return Err(Code::NOT_FOUND_FILES_INDEX);
        }
        // Explicit manual sends of local pastes override auto-sync content-type and file-size
        // settings, while automatic pulls and relayed remote pastes still follow live sync policy.
        let manual_local_override = is_local_owned && explicitly_granted;
        if !manual_local_override && !self.live_paste_sync_config().allows_paste(&paste) {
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
mod tests;
