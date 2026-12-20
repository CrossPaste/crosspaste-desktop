//! Axum router implementing every `/cli/*` endpoint (1:1 port of Kotlin `CliRouting.kt`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, RawQuery, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::properties;
use crosspaste_core::paste::search_content::create_search_terms;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state, reader};
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_platform::image::ImageWriter;
use crosspaste_storage::paste::files::{clear_rendering_files, get_file_paths};
use crosspaste_storage::paste::{PasteSearch, SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tracing::warn;

use crate::app_startup::sync_launch_at_login_from_config;
use crate::clean::CLEAN_TIME_OPTIONS;
use crate::config::{AppConfig, ConfigManager, ConfigValue};
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::pasteboard_service::PasteboardService;
use crate::rendering::OpenGraphScheduler;
use crate::sync::paste_receive::non_file_limit_bytes;
use crate::sync::sync_manager::SyncManager;

use super::api::{
    CLI_API_VERSION, CLI_AUTH_TOKEN_HEADER, CLI_IMAGE_HEIGHT_HEADER, CLI_IMAGE_WIDTH_HEADER,
    CliConfigSetRequest, CliCopyRequest, CliCopyResponse, CliDeviceDto, CliMessageDto,
    CliPairCancelRequest, CliPairInitiateRequest, CliPairSubmitRequest, CliPasteDetailDto,
    CliPasteListDto, CliPasteSummaryDto, CliPasteUpdateRequest, CliStatusDto, CliTagCreateRequest,
    CliTagDto, CliTokenArm,
};
use super::editor::{self, EditOutcome};
use super::image_transcoder::{
    CLI_IMAGE_MAX_SOURCE_BYTES, MAX_BOX_PX, read_image_bytes_bounded, transcode_image,
};
use super::pairing::{BlockOutcome, CliPairingService, InitiateOutcome, SubmitOutcome};
use super::watch::CliWatchTracker;

const DEFAULT_LIST_LIMIT: i64 = 20;
const SORT_NEWEST: &str = "newest";
const SORT_OLDEST: &str = "oldest";
const WATCH_WINDOW_LIMIT: i64 = 100;
const WATCH_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const CLI_TEXT_IDENTIFIER: &str = "text/plain";
const MAX_CLI_JSON_BODY_BYTES: usize = 128 * 1024 * 1024;
const JSON_BODY_METADATA_OVERHEAD_BYTES: usize = 64 * 1024;
const MIN_STORAGE_MIB: i64 = 256;
const MIN_CLEANUP_PERCENTAGE: i64 = 10;
const MAX_CLEANUP_PERCENTAGE: i64 = 50;
const MIN_SEARCH_WINDOW_HEIGHT: i64 = 250;
const MAX_SEARCH_WINDOW_HEIGHT: i64 = 420;

/// Kotlin `PasteTag.colors` palette for new tags created via CLI.
const TAG_COLORS: [i64; 8] = [
    0xFFFF_3B30,
    0xFFFF_9500,
    0xFFFF_CC00,
    0xFF4C_D964,
    0xFF00_7AFF,
    0xFFAF_52DE,
    0xFFFF_2D55,
    0xFF8E_8E93,
];

/// Config keys that require multi-step workflows (migration, restart, service lifecycle) and
/// therefore cannot be mutated through generic `PUT /cli/config`.
const CLI_BLOCKED_CONFIG_KEYS: [(&str, &str); 6] = [
    (
        "storagePath",
        "use the storage settings in the app instead.",
    ),
    (
        "useDefaultStoragePath",
        "use the storage settings in the app instead.",
    ),
    ("port", "the sync port is managed automatically by the app."),
    (
        "enablePasteboardListening",
        "use the pasteboard controls in the app instead.",
    ),
    (
        "enableMcpServer",
        "use the MCP server settings in the app instead.",
    ),
    (
        "mcpServerPort",
        "use the MCP server settings in the app instead.",
    ),
];

#[derive(Clone)]
pub struct CliRouterState {
    pub app_info: AppInfo,
    pub cli_pairing_service: Arc<CliPairingService>,
    pub config_manager: Arc<ConfigManager>,
    pub supports_paste_copy: Arc<AtomicBool>,
    pub apply_launch_at_login: Arc<AtomicBool>,
    pub pasteboard_service: Option<Arc<PasteboardService>>,
    pub paste_dao: Arc<SqlPasteDao>,
    pub paste_release_service: Arc<PasteReleaseService>,
    pub paste_tag_dao: Arc<SqlPasteTagDao>,
    pub open_graph_scheduler: Arc<OpenGraphScheduler>,
    pub sync_manager: Arc<SyncManager>,
    pub sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    pub user_data_path_provider: Arc<UserDataPathProvider>,
    pub image_writer: Arc<dyn ImageWriter>,
    pub image_transcode_semaphore: Arc<Semaphore>,
}

pub fn cli_router(state: CliRouterState) -> Router {
    cli_router_with_auth(state, None)
}

/// Builds the `/cli/*` Axum router. When `required_auth_token` is `Some(token)`, every request
/// must present an exact (constant-time compared) `X-CrossPaste-Cli-Token` header, enforcing
/// per-user access control on loopback TCP transports (Windows).
pub fn cli_router_with_auth(state: CliRouterState, required_auth_token: Option<String>) -> Router {
    // `/cli/copy` and `PUT /cli/paste/{id}` accept payloads up to `maxNonFilePasteSize` (default
    // 8 MiB), exceeding Axum's 2 MiB default extractor limit; they enforce a bounded per-config
    // body limit inside their handlers.
    let router = Router::new()
        .route("/cli/status", get(handle_status))
        .route("/cli/paste/latest", get(handle_paste_latest))
        .route(
            "/cli/paste/{id}",
            get(handle_paste_by_id)
                .put(handle_paste_update)
                .delete(handle_paste_delete)
                .layer(DefaultBodyLimit::disable()),
        )
        .route("/cli/paste/{id}/image", get(handle_paste_image))
        .route("/cli/paste/{id}/copy", post(handle_paste_copy))
        .route("/cli/history", get(handle_history))
        .route("/cli/watch", get(handle_watch))
        .route("/cli/devices", get(handle_devices))
        .route("/cli/devices/{id}", delete(handle_device_remove))
        .route(
            "/cli/devices/{id}/block",
            post(handle_device_block).delete(handle_device_unblock),
        )
        .route("/cli/tags", get(handle_tag_list).post(handle_tag_create))
        .route("/cli/tags/{id}", delete(handle_tag_delete))
        .route("/cli/config", get(handle_config_get).put(handle_config_set))
        .route(
            "/cli/copy",
            post(handle_copy).layer(DefaultBodyLimit::disable()),
        )
        .route("/cli/pair/nearby", get(handle_pair_nearby))
        .route("/cli/pair/token", get(handle_pair_token))
        .route("/cli/pair/initiate", post(handle_pair_initiate))
        .route("/cli/pair/submit", post(handle_pair_submit))
        .route("/cli/pair/cancel", post(handle_pair_cancel))
        .with_state(state);

    match required_auth_token {
        Some(token) => router.layer(middleware::from_fn_with_state(
            Arc::new(token),
            require_auth_token,
        )),
        None => router,
    }
}

async fn require_auth_token(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Response {
    let provided = req
        .headers()
        .get(CLI_AUTH_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok());
    match provided {
        Some(value) if constant_time_equals(value.as_bytes(), expected.as_bytes()) => {
            next.run(req).await
        }
        _ => msg(StatusCode::UNAUTHORIZED, "Unauthorized CLI request."),
    }
}

fn json_body_limit_for_non_file_mb(max_mb: i64) -> usize {
    let content_limit = usize::try_from(non_file_limit_bytes(max_mb).max(0)).unwrap_or(usize::MAX);
    // Worst-case JSON string escape expansion (6x for `\uXXXX`) plus JSON envelope overhead.
    content_limit
        .saturating_mul(6)
        .saturating_add(JSON_BODY_METADATA_OVERHEAD_BYTES)
        .min(MAX_CLI_JSON_BODY_BYTES)
}

async fn read_bounded_json<T: DeserializeOwned>(
    body: Body,
    max_mb: i64,
    subject: &str,
) -> Result<T, (StatusCode, String)> {
    let limit = json_body_limit_for_non_file_mb(max_mb);
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "{subject} exceeds the configured non-file paste limit of {max_mb} MB (maxNonFilePasteSize)."
            ),
        )
    })?;
    serde_json::from_slice::<T>(&bytes)
        .map_err(|err| (StatusCode::BAD_REQUEST, format!("Invalid JSON body: {err}")))
}

fn msg(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(CliMessageDto {
            message: message.into(),
        }),
    )
        .into_response()
}

fn parse_id(raw: &str, err_msg: &str) -> Result<i64, (StatusCode, String)> {
    raw.parse::<i64>()
        .map_err(|_| (StatusCode::BAD_REQUEST, err_msg.to_owned()))
}

async fn handle_status(State(state): State<CliRouterState>) -> Response {
    let config = state.config_manager.current();
    let paste_dao = state.paste_dao.clone();
    let sync_dao = state.sync_runtime_info_dao.clone();
    let counts = tokio::task::spawn_blocking(move || {
        let devices = sync_dao.get_all_sync_runtime_infos()?.len();
        let pastes = paste_dao.get_active_count()?;
        Ok::<_, crosspaste_storage::Error>((devices, pastes))
    })
    .await;

    match counts {
        Ok(Ok((device_count, paste_count))) => Json(CliStatusDto {
            app_version: state.app_info.app_version.clone(),
            app_instance_id: state.app_info.app_instance_id.clone(),
            api_version: CLI_API_VERSION,
            port: config.port,
            pasteboard_listening: config.enable_pasteboard_listening,
            device_count,
            paste_count,
        })
        .into_response(),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

#[derive(Deserialize, Default)]
struct IncludeRawQuery {
    #[serde(rename = "includeRaw")]
    include_raw: Option<String>,
}

async fn handle_paste_latest(
    State(state): State<CliRouterState>,
    Query(query): Query<IncludeRawQuery>,
) -> Response {
    let include_raw = query.include_raw.as_deref() == Some("true");
    let dao = state.paste_dao.clone();
    let paste = tokio::task::spawn_blocking(move || dao.get_latest_loaded_paste_data()).await;
    match paste {
        Ok(Ok(paste)) => respond_paste_detail(&state, paste, include_raw).await,
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_paste_by_id(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
    Query(query): Query<IncludeRawQuery>,
) -> Response {
    let id = match parse_id(&raw_id, "Invalid paste id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let include_raw = query.include_raw.as_deref() == Some("true");
    let dao = state.paste_dao.clone();
    let paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(id)).await;
    match paste {
        Ok(Ok(paste)) => respond_paste_detail(&state, paste, include_raw).await,
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn respond_paste_detail(
    state: &CliRouterState,
    paste: Option<PasteData>,
    include_raw: bool,
) -> Response {
    let Some(paste) = paste else {
        return msg(StatusCode::NOT_FOUND, "Paste not found.");
    };
    let tag_dao = state.paste_tag_dao.clone();
    let path_provider = state.user_data_path_provider.clone();
    let dto = tokio::task::spawn_blocking(move || {
        let tagged = !tag_dao.get_paste_tags(paste.id)?.is_empty();
        Ok::<_, crosspaste_storage::Error>(to_detail_dto(
            &paste,
            tagged,
            include_raw,
            &path_provider,
        ))
    })
    .await;
    match dto {
        Ok(Ok(dto)) => Json(dto).into_response(),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

#[derive(Deserialize, Default)]
struct PasteImageQuery {
    index: Option<usize>,
    #[serde(rename = "maxWidth")]
    max_width: Option<u32>,
    #[serde(rename = "maxHeight")]
    max_height: Option<u32>,
}

async fn handle_paste_image(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
    Query(query): Query<PasteImageQuery>,
) -> Response {
    let id = match parse_id(&raw_id, "Invalid paste id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let index = query.index.unwrap_or(0);
    let max_width = query.max_width.unwrap_or(MAX_BOX_PX);
    let max_height = query.max_height.unwrap_or(MAX_BOX_PX);

    let dao = state.paste_dao.clone();
    let path_provider = state.user_data_path_provider.clone();
    let resolved_path = tokio::task::spawn_blocking(move || {
        let Some(paste) = dao.get_no_delete_paste_data(id)? else {
            return Ok::<_, crosspaste_storage::Error>(Err((
                StatusCode::NOT_FOUND,
                format!("Paste #{id} not found."),
            )));
        };
        let path = paste
            .paste_appear_item
            .as_ref()
            .filter(|it| matches!(it, PasteItem::Files(_) | PasteItem::Images(_)))
            .and_then(|it| get_file_paths(it, &path_provider).into_iter().nth(index));
        match path {
            Some(path) => Ok(Ok(path)),
            None => Ok(Err((
                StatusCode::NOT_FOUND,
                format!("Paste #{id} has no stored file at index {index}."),
            ))),
        }
    })
    .await;

    let path = match resolved_path {
        Ok(Ok(Ok(path))) => path,
        Ok(Ok(Err((status, message)))) => return msg(status, message),
        Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let Ok(_permit) = state.image_transcode_semaphore.acquire().await else {
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Image transcode semaphore closed.",
        );
    };
    let writer = state.image_writer.clone();
    let transcoded = tokio::task::spawn_blocking(move || {
        let bytes = read_image_bytes_bounded(&path, CLI_IMAGE_MAX_SOURCE_BYTES)?;
        transcode_image(writer.as_ref(), &bytes, max_width, max_height)
    })
    .await;

    let raw = match transcoded {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            return msg(
                StatusCode::NOT_FOUND,
                format!("Paste #{id} file at index {index} is not a decodable image."),
            );
        }
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let mut response = Response::new(Body::from(raw.rgba));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(val) = HeaderValue::from_str(&raw.width.to_string()) {
        headers.insert(CLI_IMAGE_WIDTH_HEADER, val);
    }
    if let Ok(val) = HeaderValue::from_str(&raw.height.to_string()) {
        headers.insert(CLI_IMAGE_HEIGHT_HEADER, val);
    }
    response
}

async fn handle_paste_copy(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
) -> Response {
    if !state.supports_paste_copy.load(Ordering::Acquire) {
        return msg(
            StatusCode::NOT_IMPLEMENTED,
            "CrossPaste is running headless; copying a paste to the system clipboard requires the desktop app.",
        );
    }
    let id = match parse_id(&raw_id, "Invalid paste id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let dao = state.paste_dao.clone();
    let paste = match tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(id)).await {
        Ok(Ok(Some(paste))) => paste,
        Ok(Ok(None)) => return msg(StatusCode::NOT_FOUND, format!("Paste #{id} not found.")),
        Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let Some(pasteboard) = &state.pasteboard_service else {
        return msg(
            StatusCode::NOT_IMPLEMENTED,
            "System clipboard is unavailable on this platform.",
        );
    };

    if !pasteboard.try_write_pasteboard(&paste, true, None).await {
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to write paste #{id} to the system clipboard."),
        );
    }

    let dao = state.paste_dao.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || dao.update_create_time(id))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()))
    {
        warn!(%err, id, "Failed to bump paste createTime after CLI paste copy");
    }

    msg(StatusCode::OK, format!("Paste #{id} copied."))
}

async fn handle_paste_update(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
    body: Body,
) -> Response {
    let id = match parse_id(&raw_id, "Invalid paste id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let max_mb = state.config_manager.current().max_non_file_paste_size;
    let request: CliPasteUpdateRequest = match read_bounded_json(body, max_mb, "Content").await {
        Ok(req) => req,
        Err((status, message)) => return msg(status, message),
    };
    if request.content.is_empty() {
        return msg(StatusCode::BAD_REQUEST, "Content must not be empty.");
    }
    let dao = state.paste_dao.clone();
    let snapshot =
        match tokio::task::spawn_blocking(move || dao.get_no_delete_paste_snapshot(id)).await {
            Ok(Ok(Some(snapshot))) => snapshot,
            Ok(Ok(None)) => return msg(StatusCode::NOT_FOUND, format!("Paste #{id} not found.")),
            Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
            Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        };

    if snapshot.paste.paste_state != paste_state::LOADED {
        return msg(
            StatusCode::CONFLICT,
            format!("Paste #{id} is still loading; try again shortly."),
        );
    }

    let content_size = request.content.len() as i64;
    if content_size > non_file_limit_bytes(max_mb) {
        return msg(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Content ({content_size} bytes) exceeds the configured non-file paste limit of {max_mb} MB (maxNonFilePasteSize)."
            ),
        );
    }

    let old_url_item = match &snapshot.paste.paste_appear_item {
        Some(PasteItem::Url(url_item)) => Some(url_item.clone()),
        _ => None,
    };
    let type_name = snapshot.paste.paste_type().name.to_owned();
    let coordinate = snapshot.paste.paste_coordinate();
    let dao = state.paste_dao.clone();
    let new_content = request.content;
    let expected_hash = request.expected_hash;

    let outcome = tokio::task::spawn_blocking(move || {
        editor::update_content_raw(&dao, &snapshot, &new_content, &expected_hash)
    })
    .await;

    match outcome {
        Ok(Ok(EditOutcome::Updated { url_changed, .. })) => {
            if url_changed && let Some(old_url) = old_url_item {
                let has_marketing_path = old_url
                    .extra_info
                    .as_ref()
                    .and_then(|info| info.get(properties::MARKETING_PATH))
                    .is_some();
                if !has_marketing_path {
                    let path_provider = state.user_data_path_provider.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        clear_rendering_files(&PasteItem::Url(old_url), &coordinate, &path_provider)
                    })
                    .await;
                }
                state.open_graph_scheduler.enqueue(id);
            }
            msg(StatusCode::OK, format!("Paste #{id} updated."))
        }
        Ok(Ok(EditOutcome::Conflict)) => msg(
            StatusCode::CONFLICT,
            format!("Paste #{id} changed while it was being edited; fetch it again and retry."),
        ),
        Ok(Ok(EditOutcome::NotEditable)) => msg(
            StatusCode::BAD_REQUEST,
            format!("Paste #{id} ({type_name}) cannot be edited as text."),
        ),
        Ok(Ok(EditOutcome::InvalidContent { reason })) => msg(StatusCode::BAD_REQUEST, reason),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_paste_delete(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
) -> Response {
    let id = match parse_id(&raw_id, "Invalid paste id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let dao = state.paste_dao.clone();
    let deleted = tokio::task::spawn_blocking(move || {
        if dao.get_no_delete_paste_data(id)?.is_none() {
            return Ok::<_, crosspaste_storage::Error>(false);
        }
        dao.mark_delete_paste_data(id)?;
        Ok(true)
    })
    .await;

    match deleted {
        Ok(Ok(true)) => msg(StatusCode::OK, format!("Paste #{id} deleted.")),
        Ok(Ok(false)) => msg(StatusCode::NOT_FOUND, format!("Paste #{id} not found.")),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_copy(State(state): State<CliRouterState>, body: Body) -> Response {
    let max_mb = state.config_manager.current().max_non_file_paste_size;
    let request: CliCopyRequest = match read_bounded_json(body, max_mb, "Text").await {
        Ok(req) => req,
        Err((status, message)) => return msg(status, message),
    };
    if request.text.is_empty() {
        return msg(StatusCode::BAD_REQUEST, "Text must not be empty.");
    }
    let paste_item = PasteItem::Text(create::text(
        vec![CLI_TEXT_IDENTIFIER.to_owned()],
        request.text,
        None,
    ));
    if paste_item.size() > non_file_limit_bytes(max_mb) {
        return msg(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Text ({} bytes) exceeds the configured non-file paste limit of {max_mb} MB (maxNonFilePasteSize).",
                paste_item.size()
            ),
        );
    }

    let release = state.paste_release_service.clone();
    let app_instance_id = state.app_info.app_instance_id.clone();
    let item_for_release = paste_item.clone();
    let created = tokio::task::spawn_blocking(move || {
        release.create_local_paste_data(&app_instance_id, item_for_release, "CLI")
    })
    .await;

    let id = match created {
        Ok(Ok(Some(id))) => id,
        Ok(Ok(None)) => {
            return msg(
                StatusCode::BAD_REQUEST,
                "Text was discarded by paste processing rules.",
            );
        }
        Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    if state.supports_paste_copy.load(Ordering::Acquire)
        && let Some(pasteboard) = &state.pasteboard_service
        && !pasteboard
            .try_write_pasteboard_item_with_id(Some(id), &paste_item, true)
            .await
    {
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Stored paste #{id} in history but failed to write the system clipboard."),
        );
    }

    Json(CliCopyResponse { id }).into_response()
}

struct ListFilters {
    paste_type_list: Vec<i32>,
    tag_id: Option<i64>,
}

async fn parse_list_filters(
    raw_query: Option<&str>,
    tag_dao: &Arc<SqlPasteTagDao>,
) -> Result<ListFilters, (StatusCode, String)> {
    let mut type_names = Vec::new();
    let mut tag_name: Option<String> = None;

    if let Some(qs) = raw_query {
        for (k, v) in form_urlencoded::parse(qs.as_bytes()) {
            if k == "type" {
                type_names.push(v.into_owned());
            } else if k == "tag" && tag_name.is_none() {
                tag_name = Some(v.into_owned());
            }
        }
    }

    let mut paste_type_list = Vec::with_capacity(type_names.len());
    for name in type_names {
        let Some(pt) = PasteType::ALL
            .iter()
            .find(|pt| pt.name.eq_ignore_ascii_case(&name))
        else {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Unknown paste type: '{name}'."),
            ));
        };
        paste_type_list.push(pt.code);
    }

    let tag_id = if let Some(name) = tag_name {
        let tag_dao = tag_dao.clone();
        let lookup = name.clone();
        let found = tokio::task::spawn_blocking(move || {
            let tags = tag_dao.get_all_tags()?;
            Ok::<_, crosspaste_storage::Error>(
                tags.into_iter()
                    .find(|t| t.name.eq_ignore_ascii_case(&lookup))
                    .map(|t| t.id),
            )
        })
        .await;
        match found {
            Ok(Ok(Some(id))) => Some(id),
            Ok(Ok(None)) => {
                return Err((StatusCode::BAD_REQUEST, format!("Unknown tag: '{name}'.")));
            }
            Ok(Err(err)) => return Err((StatusCode::INTERNAL_SERVER_ERROR, err.to_string())),
            Err(err) => return Err((StatusCode::INTERNAL_SERVER_ERROR, err.to_string())),
        }
    } else {
        None
    };

    Ok(ListFilters {
        paste_type_list,
        tag_id,
    })
}

async fn handle_history(
    State(state): State<CliRouterState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let filters = match parse_list_filters(raw_query.as_deref(), &state.paste_tag_dao).await {
        Ok(f) => f,
        Err((status, message)) => return msg(status, message),
    };

    let mut limit = DEFAULT_LIST_LIMIT;
    let mut sort_param: Option<String> = None;
    let mut query_text = String::new();

    if let Some(qs) = raw_query.as_deref() {
        for (k, v) in form_urlencoded::parse(qs.as_bytes()) {
            match k.as_ref() {
                "limit" => {
                    if let Ok(parsed) = v.parse::<i64>() {
                        limit = parsed.clamp(1, 1000);
                    }
                }
                "sort" if sort_param.is_none() => {
                    sort_param = Some(v.into_owned());
                }
                "q" if query_text.is_empty() => {
                    query_text = v.into_owned();
                }
                _ => {}
            }
        }
    }

    let sort_newest_first = match sort_param
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some(SORT_NEWEST) => true,
        Some(SORT_OLDEST) => false,
        Some(_) => {
            let bad = sort_param.as_deref().unwrap_or_default();
            return msg(
                StatusCode::BAD_REQUEST,
                format!("Unknown sort order: '{bad}'. Use '{SORT_NEWEST}' or '{SORT_OLDEST}'."),
            );
        }
    };

    let search_terms = if query_text.trim().is_empty() {
        Vec::new()
    } else {
        create_search_terms(&query_text)
    };
    let has_search_terms = !search_terms.is_empty();

    let dao = state.paste_dao.clone();
    let tag_dao = state.paste_tag_dao.clone();
    let search = PasteSearch {
        search_terms,
        local: None,
        paste_type_list: filters.paste_type_list,
        include_unknown_paste_type: false,
        sort: sort_newest_first,
        tag: filters.tag_id,
        limit,
    };

    let result = tokio::task::spawn_blocking(move || {
        let rows = dao.search_paste_data(&search)?;
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let tag_counts = tag_dao.count_tags_for_pastes(&ids)?;
        let total = if has_search_terms {
            rows.len() as i64
        } else {
            dao.get_active_count()?
        };
        let items: Vec<CliPasteSummaryDto> = rows
            .iter()
            .map(|row| {
                let tagged = tag_counts.get(&row.id).copied().unwrap_or(0) > 0;
                to_summary_dto(row, tagged)
            })
            .collect();
        Ok::<_, crosspaste_storage::Error>(CliPasteListDto { items, total })
    })
    .await;

    match result {
        Ok(Ok(dto)) => Json(dto).into_response(),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_watch(
    State(state): State<CliRouterState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let filters = match parse_list_filters(raw_query.as_deref(), &state.paste_tag_dao).await {
        Ok(f) => f,
        Err((status, message)) => return msg(status, message),
    };

    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(64);
    let paste_dao = state.paste_dao.clone();
    let tag_dao = state.paste_tag_dao.clone();

    tokio::spawn(async move {
        let mut change_rx = paste_dao.subscribe_changes();
        // Establish initial baseline snapshot synchronously before reporting arrivals.
        let baseline = {
            let dao = paste_dao.clone();
            tokio::task::spawn_blocking(move || dao.get_paste_data_list(WATCH_WINDOW_LIMIT))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        };
        let mut tracker = CliWatchTracker::new(&baseline, WATCH_WINDOW_LIMIT as usize);
        let mut heartbeat = tokio::time::interval(WATCH_HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // First tick resolves immediately; skip it so heartbeat fires after 10s.
        heartbeat.tick().await;

        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if tx.send(Ok("\n".to_owned())).await.is_err() {
                        break;
                    }
                }
                changed = change_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let dao = paste_dao.clone();
                    let Ok(Ok(rows)) = tokio::task::spawn_blocking(move || {
                        dao.get_paste_data_list(WATCH_WINDOW_LIMIT)
                    }).await else {
                        continue;
                    };
                    let arrived = tracker.on_window(&rows);
                    if arrived.is_empty() {
                        continue;
                    }
                    let tag_dao_blocking = tag_dao.clone();
                    let type_filter = filters.paste_type_list.clone();
                    let tag_filter = filters.tag_id;
                    let Ok(Ok(lines)) = tokio::task::spawn_blocking(move || {
                        let mut out = Vec::new();
                        for row in &arrived {
                            if !type_filter.is_empty() && !type_filter.contains(&row.paste_type) {
                                continue;
                            }
                            let tag_ids = tag_dao_blocking.get_paste_tags(row.id)?;
                            if let Some(required_tag) = tag_filter
                                && !tag_ids.contains(&required_tag)
                            {
                                continue;
                            }
                            let dto = to_summary_dto(row, !tag_ids.is_empty());
                            if let Ok(mut line) = serde_json::to_string(&dto) {
                                line.push('\n');
                                out.push(line);
                            }
                        }
                        Ok::<_, crosspaste_storage::Error>(out)
                    }).await else {
                        continue;
                    };
                    for line in lines {
                        if tx.send(Ok(line)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    response
}

async fn handle_devices(State(state): State<CliRouterState>) -> Response {
    let sync_dao = state.sync_runtime_info_dao.clone();
    let devices = tokio::task::spawn_blocking(move || sync_dao.get_all_sync_runtime_infos()).await;
    match devices {
        Ok(Ok(infos)) => {
            let list: Vec<CliDeviceDto> = infos
                .into_iter()
                .map(|info| CliDeviceDto {
                    app_instance_id: info.app_instance_id,
                    device_name: info.device_name,
                    note_name: info.note_name,
                    platform: info.platform.name,
                    app_version: info.app_version,
                    connect_state: info.connect_state,
                    connect_host_address: info.connect_host_address,
                    port: info.port,
                    allow_send: info.allow_send,
                    allow_receive: info.allow_receive,
                })
                .collect();
            Json(list).into_response()
        }
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_device_remove(
    State(state): State<CliRouterState>,
    Path(app_instance_id): Path<String>,
) -> Response {
    let sync_dao = state.sync_runtime_info_dao.clone();
    let id_lookup = app_instance_id.clone();
    let info =
        tokio::task::spawn_blocking(move || sync_dao.get_sync_runtime_info(&id_lookup)).await;
    let info = match info {
        Ok(Ok(Some(info))) => info,
        Ok(Ok(None)) => {
            return msg(
                StatusCode::NOT_FOUND,
                format!("Device {app_instance_id} is not paired."),
            );
        }
        Ok(Err(err)) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => return msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let display_name = info
        .note_name
        .filter(|n| !n.is_empty())
        .unwrap_or(info.device_name);
    state.sync_manager.remove_sync_handler(&app_instance_id);
    msg(StatusCode::OK, format!("Removed {display_name}."))
}

async fn handle_device_block(
    State(state): State<CliRouterState>,
    Path(app_instance_id): Path<String>,
) -> Response {
    match state.cli_pairing_service.block_device(&app_instance_id) {
        BlockOutcome::Blocked(message) => msg(StatusCode::OK, message),
        BlockOutcome::AlreadyPaired(message) => msg(StatusCode::CONFLICT, message),
        BlockOutcome::NotFound(message) => msg(StatusCode::NOT_FOUND, message),
        BlockOutcome::Error(message) => msg(StatusCode::INTERNAL_SERVER_ERROR, message),
    }
}

async fn handle_device_unblock(
    State(state): State<CliRouterState>,
    Path(app_instance_id): Path<String>,
) -> Response {
    match state.cli_pairing_service.unblock_device(&app_instance_id) {
        Ok(true) => msg(StatusCode::OK, format!("Unblocked {app_instance_id}.")),
        Ok(false) => msg(
            StatusCode::NOT_FOUND,
            format!("Device {app_instance_id} is not blocked."),
        ),
        Err(message) => msg(StatusCode::INTERNAL_SERVER_ERROR, message),
    }
}

async fn handle_tag_list(State(state): State<CliRouterState>) -> Response {
    let tag_dao = state.paste_tag_dao.clone();
    let tags = tokio::task::spawn_blocking(move || tag_dao.get_all_tags()).await;
    match tags {
        Ok(Ok(tags)) => {
            let list: Vec<CliTagDto> = tags
                .into_iter()
                .map(|tag| CliTagDto {
                    id: tag.id,
                    name: tag.name,
                    color: tag.color,
                })
                .collect();
            Json(list).into_response()
        }
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_tag_create(
    State(state): State<CliRouterState>,
    Json(request): Json<CliTagCreateRequest>,
) -> Response {
    if request.name.trim().is_empty() {
        return msg(StatusCode::BAD_REQUEST, "Tag name must not be blank.");
    }
    let tag_dao = state.paste_tag_dao.clone();
    let name = request.name;
    let created = tokio::task::spawn_blocking(move || {
        let next_sort = tag_dao.get_max_sort_order()? + 1;
        let idx = (next_sort.rem_euclid(TAG_COLORS.len() as i64)) as usize;
        let color = TAG_COLORS[idx];
        let id = tag_dao.create_paste_tag(&name, color)?;
        Ok::<_, crosspaste_storage::Error>(CliTagDto { id, name, color })
    })
    .await;

    match created {
        Ok(Ok(tag)) => Json(tag).into_response(),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_tag_delete(
    State(state): State<CliRouterState>,
    Path(raw_id): Path<String>,
) -> Response {
    let id = match parse_id(&raw_id, "Invalid tag id.") {
        Ok(id) => id,
        Err((status, message)) => return msg(status, message),
    };
    let tag_dao = state.paste_tag_dao.clone();
    match tokio::task::spawn_blocking(move || tag_dao.delete_paste_tag(id)).await {
        Ok(Ok(())) => msg(StatusCode::OK, format!("Tag #{id} deleted.")),
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn handle_config_get(State(state): State<CliRouterState>) -> Response {
    let config = state.config_manager.current();
    Json(config).into_response()
}

async fn handle_config_set(
    State(state): State<CliRouterState>,
    Json(request): Json<CliConfigSetRequest>,
) -> Response {
    if let Some((_, hint)) = CLI_BLOCKED_CONFIG_KEYS
        .iter()
        .find(|(blocked, _)| *blocked == request.key)
    {
        return msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Config key '{}' cannot be changed via the CLI; {hint}",
                request.key
            ),
        );
    }

    if request.key == "enableAutoStartUp" && !state.supports_paste_copy.load(Ordering::Acquire) {
        return msg(
            StatusCode::BAD_REQUEST,
            "Config key 'enableAutoStartUp' cannot be changed via the CLI in headless mode; use the desktop app settings instead.",
        );
    }

    let current = state.config_manager.current();
    let Ok(Value::Object(current_map)) = serde_json::to_value(&current) else {
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to inspect configuration.",
        );
    };

    let Some(existing) = current_map.get(&request.key) else {
        return msg(
            StatusCode::BAD_REQUEST,
            format!("Unknown config key: '{}'.", request.key),
        );
    };

    let Some(parsed) = parse_config_value(existing, &request.key, &request.value) else {
        return msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid value '{}' for config key '{}'.",
                request.value, request.key
            ),
        );
    };

    let parsed = match validate_config_value(&request.key, parsed) {
        Ok(validated) => validated,
        Err(reason) => return msg(StatusCode::BAD_REQUEST, reason),
    };

    // Validate the candidate deserializes cleanly into AppConfig before persisting.
    let mut candidate_map = current_map.clone();
    let candidate_json_val = config_value_to_json(&parsed);
    candidate_map.insert(request.key.clone(), candidate_json_val.clone());
    let Ok(candidate_cfg) = serde_json::from_value::<AppConfig>(Value::Object(candidate_map))
    else {
        return msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid value '{}' for config key '{}'.",
                request.value, request.key
            ),
        );
    };
    let observed_candidate = serde_json::to_value(&candidate_cfg)
        .ok()
        .and_then(|v| v.get(&request.key).cloned());
    if observed_candidate.as_ref() != Some(&candidate_json_val) {
        return msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid value '{}' for config key '{}'.",
                request.value, request.key
            ),
        );
    }

    let config_manager = state.config_manager.clone();
    let key = request.key.clone();
    let parsed_for_write = parsed.clone();
    let updated = tokio::task::spawn_blocking(move || {
        config_manager.update_fields(&[(key.as_str(), parsed_for_write)])
    })
    .await;

    match updated {
        Ok(Ok(after)) => {
            let observed = serde_json::to_value(&after)
                .ok()
                .and_then(|v| v.get(&request.key).cloned());
            if observed.as_ref() != Some(&candidate_json_val) {
                return msg(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Config '{}' was not applied.", request.key),
                );
            }
            if request.key == "enableAutoStartUp"
                && state.apply_launch_at_login.load(Ordering::Acquire)
            {
                let config_manager = state.config_manager.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    sync_launch_at_login_from_config(&config_manager);
                })
                .await;
            }
            msg(
                StatusCode::OK,
                format!("Config '{}' set to '{}'.", request.key, request.value),
            )
        }
        Ok(Err(err)) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => msg(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

fn validate_config_value(key: &str, value: ConfigValue) -> Result<ConfigValue, String> {
    match (key, &value) {
        ("maxStorage", ConfigValue::Int(v)) if *v < MIN_STORAGE_MIB => Err(format!(
            "Config 'maxStorage' must be at least {MIN_STORAGE_MIB} MiB (set 'enableThresholdCleanup' to false to disable threshold cleanup)."
        )),
        ("cleanupPercentage", ConfigValue::Int(v))
            if !(MIN_CLEANUP_PERCENTAGE..=MAX_CLEANUP_PERCENTAGE).contains(v) =>
        {
            Err(format!(
                "Config 'cleanupPercentage' must be between {MIN_CLEANUP_PERCENTAGE} and {MAX_CLEANUP_PERCENTAGE}."
            ))
        }
        ("searchWindowHeight", ConfigValue::Int(v))
            if !(MIN_SEARCH_WINDOW_HEIGHT..=MAX_SEARCH_WINDOW_HEIGHT).contains(v) =>
        {
            Err(format!(
                "Config 'searchWindowHeight' must be between {MIN_SEARCH_WINDOW_HEIGHT} and {MAX_SEARCH_WINDOW_HEIGHT}."
            ))
        }
        ("imageCleanTimeIndex" | "fileCleanTimeIndex", ConfigValue::Int(v))
            if *v < 0 || *v >= CLEAN_TIME_OPTIONS.len() as i64 =>
        {
            Err(format!(
                "Config '{key}' must be between 0 and {}.",
                CLEAN_TIME_OPTIONS.len() - 1
            ))
        }
        ("maxNonFilePasteSize" | "maxSyncFileSize", ConfigValue::Int(v)) if *v < 1 => {
            Err(format!("Config '{key}' must be at least 1 MiB."))
        }
        ("maxBackupFileSize", ConfigValue::Int(v)) if *v < 0 => {
            Err("Config 'maxBackupFileSize' must be at least 0 MiB.".into())
        }
        ("pastePanelButtonSize", ConfigValue::String(s)) => {
            match s.trim().to_ascii_lowercase().as_str() {
                "normal" => Ok(ConfigValue::String("normal".into())),
                "small" => Ok(ConfigValue::String("small".into())),
                _ => Err("Config 'pastePanelButtonSize' must be 'normal' or 'small'.".into()),
            }
        }
        ("proxyType", ConfigValue::String(s)) => match s.trim().to_ascii_uppercase().as_str() {
            "HTTP" => Ok(ConfigValue::String("HTTP".into())),
            "SOCKS" => Ok(ConfigValue::String("SOCKS".into())),
            _ => Err("Config 'proxyType' must be 'HTTP' or 'SOCKS'.".into()),
        },
        _ => Ok(value),
    }
}

fn parse_config_value(existing: &Value, key: &str, raw: &str) -> Option<ConfigValue> {
    match existing {
        Value::Bool(_) => match raw.to_ascii_lowercase().as_str() {
            "true" => Some(ConfigValue::Bool(true)),
            "false" => Some(ConfigValue::Bool(false)),
            _ => None,
        },
        Value::Number(_) => raw.parse::<i64>().ok().map(ConfigValue::Int),
        Value::String(_) => Some(ConfigValue::String(raw.to_owned())),
        Value::Null if key == "language" => Some(ConfigValue::String(raw.to_owned())),
        _ => None,
    }
}

fn config_value_to_json(val: &ConfigValue) -> Value {
    match val {
        ConfigValue::Bool(v) => Value::Bool(*v),
        ConfigValue::Int(v) => Value::Number((*v).into()),
        ConfigValue::String(v) => Value::String(v.clone()),
    }
}

#[derive(Deserialize, Default)]
struct NearbyQuery {
    refresh: Option<String>,
}

async fn handle_pair_nearby(
    State(state): State<CliRouterState>,
    Query(query): Query<NearbyQuery>,
) -> Response {
    let refresh = query.refresh.as_deref() == Some("true");
    let devices = state.cli_pairing_service.nearby_devices(refresh).await;
    Json(devices).into_response()
}

#[derive(Deserialize, Default)]
struct TokenQuery {
    arm: Option<String>,
}

async fn handle_pair_token(
    State(state): State<CliRouterState>,
    Query(query): Query<TokenQuery>,
) -> Response {
    if let Some(arm) = CliTokenArm::from_query(query.arm.as_deref()) {
        state.cli_pairing_service.arm_acceptance_window(arm);
    }
    Json(state.cli_pairing_service.pairing_token()).into_response()
}

async fn handle_pair_initiate(
    State(state): State<CliRouterState>,
    Json(request): Json<CliPairInitiateRequest>,
) -> Response {
    if request.app_instance_id.trim().is_empty() {
        return msg(StatusCode::BAD_REQUEST, "appInstanceId must not be blank.");
    }
    match state
        .cli_pairing_service
        .initiate(&request.app_instance_id)
        .await
    {
        InitiateOutcome::Started(session) => Json(session).into_response(),
        InitiateOutcome::DeviceNotFound(message) => msg(StatusCode::NOT_FOUND, message),
        InitiateOutcome::AlreadyPaired(message) => msg(StatusCode::CONFLICT, message),
        InitiateOutcome::UnsupportedPeer(message) => msg(StatusCode::BAD_REQUEST, message),
        InitiateOutcome::Unavailable(message) => msg(StatusCode::BAD_GATEWAY, message),
    }
}

async fn handle_pair_submit(
    State(state): State<CliRouterState>,
    Json(request): Json<CliPairSubmitRequest>,
) -> Response {
    match state
        .cli_pairing_service
        .submit(&request.session_id, &request.code)
        .await
    {
        SubmitOutcome::Completed(result) => Json(result).into_response(),
        SubmitOutcome::SessionNotFound => msg(
            StatusCode::NOT_FOUND,
            "Pairing session not found or expired; start pairing again.",
        ),
        SubmitOutcome::InvalidCode => msg(
            StatusCode::BAD_REQUEST,
            "The pairing code must be exactly 6 digits.",
        ),
    }
}

async fn handle_pair_cancel(
    State(state): State<CliRouterState>,
    Json(request): Json<CliPairCancelRequest>,
) -> Response {
    if state.cli_pairing_service.cancel(&request.session_id).await {
        msg(StatusCode::OK, "Pairing cancelled.")
    } else {
        msg(
            StatusCode::NOT_FOUND,
            "Pairing session not found or expired.",
        )
    }
}

fn paste_preview(paste: &PasteData) -> String {
    if paste.paste_state == paste_state::LOADING {
        return "Loading...".to_owned();
    }
    match &paste.paste_appear_item {
        Some(item) => {
            if let Some(name) = item.user_edit_name()
                && !name.is_empty()
            {
                return name;
            }
            reader::get_summary(item)
        }
        None => String::new(),
    }
}

fn to_summary_dto(paste: &PasteData, tagged: bool) -> CliPasteSummaryDto {
    CliPasteSummaryDto {
        id: paste.id,
        type_name: paste.paste_type().name.to_owned(),
        source: paste.source.clone(),
        size: paste.size,
        tagged,
        create_time: paste.create_time,
        preview: paste_preview(paste),
        remote: paste.remote,
    }
}

fn to_detail_dto(
    paste: &PasteData,
    tagged: bool,
    include_raw: bool,
    path_provider: &UserDataPathProvider,
) -> CliPasteDetailDto {
    let content = paste.paste_appear_item.as_ref().map(reader::get_summary);
    let raw_content = if include_raw {
        paste.paste_appear_item.as_ref().map(reader::get_raw)
    } else {
        None
    };
    let file_paths = paste
        .paste_appear_item
        .as_ref()
        .filter(|it| matches!(it, PasteItem::Files(_) | PasteItem::Images(_)))
        .map(|it| {
            get_file_paths(it, path_provider)
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();

    CliPasteDetailDto {
        id: paste.id,
        type_name: paste.paste_type().name.to_owned(),
        source: paste.source.clone(),
        size: paste.size,
        tagged,
        create_time: paste.create_time,
        remote: paste.remote,
        hash: paste.hash.clone(),
        content,
        raw_content,
        file_paths,
    }
}
