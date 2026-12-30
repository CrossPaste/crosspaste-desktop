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

use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{fail_response, fail_response_with, receive_json, success_response};
use crate::routing::auth::{PairedChannelContext, PairedRoutingState, enforce_receive_channel};
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_receive::{bind_peer_with_limit, non_file_limit_bytes, store_live};
use crate::sync::paste_sync_service::{PasteSyncService, RELAY_SEEN_HEADER};
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::sync_manager::SyncManager;

pub struct PasteRouting {
    pub(super) app_instance_id: String,
    pub(super) sync_manager: Arc<SyncManager>,
    pub(super) push_sessions: Arc<PushSessionManager>,
    pub(super) paste_dao: Arc<SqlPasteDao>,
    max_non_file_bytes: i64,
    enable_encrypt_sync: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    secure_store: Option<Arc<crate::secure::SecureStore>>,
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
            enable_encrypt_sync: false,
            config_manager: None,
            secure_store: None,
            paste_sync: None,
            file_pull: None,
        }
    }

    pub fn with_encrypt_sync(mut self, enabled: bool) -> Self {
        self.enable_encrypt_sync = enabled;
        self
    }

    pub fn with_config_manager(
        mut self,
        config_manager: Arc<crate::config::ConfigManager>,
    ) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    pub fn with_secure_store(mut self, secure_store: Arc<crate::secure::SecureStore>) -> Self {
        self.secure_store = Some(secure_store);
        self
    }

    pub(super) fn require_encrypt_sync(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.enable_encrypt_sync, |m| {
                m.current().sync.enable_encrypt_sync
            })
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

impl PairedRoutingState for PasteRouting {
    fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    fn require_encrypt_sync(&self) -> bool {
        self.require_encrypt_sync()
    }

    fn sync_manager(&self) -> &SyncManager {
        &self.sync_manager
    }

    fn is_paired(&self, peer: &str) -> Result<bool, crosspaste_storage::Error> {
        match &self.secure_store {
            Some(store) => store.exist_crypt_public_key(peer),
            None => self.sync_manager.is_paired(peer),
        }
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
    ctx: PairedChannelContext,
    request: Request,
) -> Response {
    let (peer, request) = match enforce_receive_channel(ctx, request).await {
        Ok(authorized) => authorized,
        Err(response) => return response,
    };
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
    bind_peer_with_limit(&mut paste, &peer, routing.live_max_non_file_bytes());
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
