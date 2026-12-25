//! Kotlin `PasteRouting`'s live delivery of clipboard records over HTTP.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use crosspaste_core::dto::push::headers as push_headers;
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::paste::SqlPasteDao;

use crate::net::paste_client::HEADER_TARGET_APP_INSTANCE_ID;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, receive_json, success_response,
};
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_receive::{bind_peer, non_file_limit_bytes, store_live};
use crate::sync::paste_sync_service::{PasteSyncService, RELAY_SEEN_HEADER};
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::sync_manager::SyncManager;

pub struct PasteRouting {
    pub(super) app_instance_id: String,
    pub(super) sync_manager: Arc<SyncManager>,
    pub(super) push_sessions: Arc<PushSessionManager>,
    pub(super) paste_dao: Arc<SqlPasteDao>,
    max_non_file_bytes: i64,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    paste_sync: Option<Arc<PasteSyncService>>,
    pub(super) file_pull: Option<Arc<PastePullService>>,
}

impl PasteRouting {
    pub fn new(
        app_instance_id: String,
        sync_manager: Arc<SyncManager>,
        paste_dao: Arc<SqlPasteDao>,
        max_non_file_paste_size: i64,
        push_sessions: Arc<PushSessionManager>,
    ) -> Self {
        Self {
            app_instance_id,
            sync_manager,
            paste_dao,
            push_sessions,
            max_non_file_bytes: non_file_limit_bytes(max_non_file_paste_size),
            config_manager: None,
            paste_sync: None,
            file_pull: None,
        }
    }

    pub fn with_config_manager(
        mut self,
        config_manager: Arc<crate::config::ConfigManager>,
    ) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    fn live_max_non_file_bytes(&self) -> i64 {
        self.config_manager
            .as_ref()
            .map_or(self.max_non_file_bytes, |m| {
                non_file_limit_bytes(m.current().sync.max_non_file_paste_size_mib)
            })
    }
    pub fn with_paste_sync(mut self, paste_sync: Arc<PasteSyncService>) -> Self {
        self.paste_sync = Some(paste_sync);
        self
    }

    pub fn with_file_pull(mut self, file_pull: Arc<PastePullService>) -> Self {
        self.file_pull = Some(file_pull);
        self
    }
}

pub fn paste_routing(routing: Arc<PasteRouting>) -> Router {
    Router::new()
        .route(
            crosspaste_core::dto::push::PUSH_PREPARE_PATH,
            post(sync_paste),
        )
        .merge(super::push::push_routes())
        .with_state(routing)
}

async fn sync_paste(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    request: Request,
) -> Response {
    let target = request
        .headers()
        .get(HEADER_TARGET_APP_INSTANCE_ID)
        .and_then(|value| value.to_str().ok());
    if target != Some(routing.app_instance_id.as_str()) {
        return fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
    }
    let Some(handler) = routing.sync_manager.get_sync_handler(&peer) else {
        return fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID);
    };
    if !handler.current_sync_runtime_info().allow_receive {
        return fail_response(StandardErrorCode::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
    }

    let headers = request.headers().clone();
    let push_mode = headers
        .get(push_headers::SYNC_MODE)
        .is_some_and(|value| value == push_headers::SYNC_MODE_PUSH);
    let body = match receive_body(request).await {
        Ok(body) => body,
        Err(ReceiveError::DecryptFail) => return fail_response(StandardErrorCode::DECRYPT_FAIL),
        Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                StandardErrorCode::INVALID_PARAMETER,
                "Paste payload exceeds route limit",
            );
        }
        Err(ReceiveError::EncryptFail | ReceiveError::Unreadable) => {
            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
        }
    };
    let Some(mut paste) = receive_json::<PasteData>(&headers, &body) else {
        return fail_response(StandardErrorCode::UNKNOWN_ERROR);
    };
    bind_peer(&mut paste, &peer);
    let seen_header = headers
        .get(RELAY_SEEN_HEADER)
        .and_then(|value| value.to_str().ok());
    if push_mode {
        let seen = seen_header
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .take(256)
            .map(str::to_owned)
            .collect();
        return super::push::prepare(routing.push_sessions.clone(), paste, seen).await;
    }
    let result = if paste.is_file_type()
        && let Some(file_pull) = &routing.file_pull
    {
        let seen = seen_header
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .take(256)
            .map(str::to_owned)
            .collect();
        file_pull.receive_live_file_with_seen(paste, seen).await
    } else if let Some(sync) = &routing.paste_sync {
        sync.receive_live(
            paste,
            seen_header.into_iter().flat_map(|value| value.split(',')),
        )
        .await
    } else {
        store_live(
            routing.paste_dao.clone(),
            paste,
            routing.live_max_non_file_bytes(),
        )
        .await
        .map(drop)
    };
    match result {
        Ok(_) => success_response(),
        Err(code) => fail_response(code),
    }
}

#[cfg(test)]
mod tests;
