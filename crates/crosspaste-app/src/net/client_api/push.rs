//! Kotlin `PushClientApi` for preparing, uploading and completing a file push.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH, PushCompleteResponse,
    PushPrepareResponse, headers,
};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use reqwest::Url;
use reqwest::header::{HeaderMap, HeaderValue};

use super::{ClientApiError, ClientApiResult, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::sync::paste_sync_service::RELAY_SEEN_HEADER;

const CHUNK_TIMEOUT: Duration = Duration::from_secs(50);
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(10);
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(10);
const ICON_TIMEOUT: Duration = Duration::from_secs(30);

pub struct PushClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    chunk_timeout: Duration,
}

impl PushClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
            config_manager: None,
            chunk_timeout: CHUNK_TIMEOUT,
        }
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    fn encrypt_sync(&self) -> bool {
        self.config_manager
            .as_ref()
            .map_or(self.encrypt_sync, |m| m.current().enable_encrypt_sync)
    }

    #[cfg(test)]
    pub(crate) fn with_chunk_timeout(mut self, timeout: Duration) -> Self {
        self.chunk_timeout = timeout;
        self
    }

    pub async fn prepare_push(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<PushPrepareResponse> {
        self.prepare_push_with_seen(paste, peer, address, &[]).await
    }

    pub async fn prepare_push_with_seen(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
        seen: &[String],
    ) -> ClientApiResult<PushPrepareResponse> {
        let mut request_headers = HeaderMap::new();
        request_headers.insert(
            headers::SYNC_MODE,
            HeaderValue::from_static(headers::SYNC_MODE_PUSH),
        );
        if !seen.is_empty()
            && let Ok(value) = HeaderValue::from_str(&seen.join(","))
        {
            request_headers.insert(RELAY_SEEN_HEADER, value);
        }
        request_json(
            self.paste_client
                .post_push_json(
                    paste,
                    self.target(peer),
                    &self.paste_client.peer_url(
                        peer,
                        address,
                        PUSH_PREPARE_PATH.trim_start_matches('/'),
                    ),
                    DEFAULT_TIMEOUT,
                    request_headers,
                )
                .await,
        )
    }

    pub async fn push_chunk(
        &self,
        session: &PushPrepareResponse,
        index: i32,
        bytes: Vec<u8>,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        let mut request_headers = session_headers(session)?;
        request_headers.insert(headers::CHUNK_INDEX, index.into());
        request_unit(
            self.paste_client
                .post_binary(
                    bytes,
                    "application/octet-stream",
                    self.target(peer),
                    &self.paste_client.peer_url(
                        peer,
                        address,
                        FILE_PUSH_PATH.trim_start_matches('/'),
                    ),
                    self.chunk_timeout,
                    request_headers,
                )
                .await,
        )
    }

    pub async fn notify_file_pull(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        self.notify_file_pull_with_seen(paste, peer, address, &[])
            .await
    }

    pub async fn notify_file_pull_with_seen(
        &self,
        paste: &PasteData,
        peer: &str,
        address: &HostAndPort,
        seen: &[String],
    ) -> ClientApiResult<()> {
        let mut request_headers = HeaderMap::new();
        if !seen.is_empty()
            && let Ok(value) = HeaderValue::from_str(&seen.join(","))
        {
            request_headers.insert(RELAY_SEEN_HEADER, value);
        }
        request_unit(
            self.paste_client
                .post_push_json(
                    paste,
                    self.target(peer),
                    &self.paste_client.peer_url(
                        peer,
                        address,
                        PUSH_PREPARE_PATH.trim_start_matches('/'),
                    ),
                    NOTIFY_TIMEOUT,
                    request_headers,
                )
                .await,
        )
    }

    pub async fn complete_push(
        &self,
        session: &PushPrepareResponse,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<PushCompleteResponse> {
        request_json(
            self.paste_client
                .post_binary(
                    Vec::new(),
                    "application/json",
                    self.target(peer),
                    &self.paste_client.peer_url(
                        peer,
                        address,
                        PUSH_COMPLETE_PATH.trim_start_matches('/'),
                    ),
                    COMPLETE_TIMEOUT,
                    session_headers(session)?,
                )
                .await,
        )
    }

    pub async fn push_icon(
        &self,
        source: &str,
        bytes: Vec<u8>,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        let mut url = Url::parse(&self.paste_client.peer_url(
            peer,
            address,
            ICON_PUSH_PREFIX.trim_matches('/'),
        ))
        .map_err(|error| {
            ClientApiError::with_code(Code::PUSH_CHUNK_UPLOAD_FAIL, error.to_string())
        })?;
        url.path_segments_mut()
            .map_err(|()| {
                ClientApiError::with_code(Code::PUSH_CHUNK_UPLOAD_FAIL, "Invalid icon URL")
            })?
            .push(source);
        request_unit(
            self.paste_client
                .post_binary(
                    bytes,
                    "application/octet-stream",
                    self.target(peer),
                    url.as_str(),
                    ICON_TIMEOUT,
                    HeaderMap::new(),
                )
                .await,
        )
    }

    fn target<'a>(&self, peer: &'a str) -> Target<'a> {
        Target {
            app_instance_id: peer,
            secure: !self.paste_client.peer_uses_tls(peer) && self.encrypt_sync(),
        }
    }
}

fn session_headers(session: &PushPrepareResponse) -> ClientApiResult<HeaderMap> {
    let token = HeaderValue::from_str(&session.session_token).map_err(|_| {
        ClientApiError::with_code(Code::PUSH_PREPARE_FAIL, "Invalid push session token")
    })?;
    let mut request_headers = HeaderMap::new();
    request_headers.insert(headers::SESSION_TOKEN, token);
    request_headers.insert(headers::PASTE_ID, session.paste_id.into());
    Ok(request_headers)
}
