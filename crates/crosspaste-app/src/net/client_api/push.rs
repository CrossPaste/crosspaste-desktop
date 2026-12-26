//! Kotlin `PushClientApi` for preparing, uploading and completing a file push.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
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
use crate::protocol::RELAY_SEEN_HEADER;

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
            .map_or(self.encrypt_sync, |m| m.current().sync.enable_encrypt_sync)
    }

    fn should_encrypt(&self, peer: &str, use_tls: bool) -> bool {
        !use_tls && (self.encrypt_sync() || self.paste_client.peer_requires_encrypt_sync(peer))
    }

    fn is_decrypt_fail(error: &ClientApiError) -> bool {
        error.error_code() == Some(Code::DECRYPT_FAIL.code())
    }

    /// Executes a push HTTP call and, if a legacy v3 peer rejects an unencrypted request with
    /// `DECRYPT_FAIL` because its local `enableEncryptSync` is enabled (`#5355`), retries once
    /// with encryption and caches the peer on [`PasteClient`].
    async fn send_with_encrypt_retry<T, F, Fut>(
        &self,
        peer: &str,
        use_tls: bool,
        mut send: F,
    ) -> ClientApiResult<T>
    where
        F: FnMut(bool) -> Fut,
        Fut: Future<Output = ClientApiResult<T>>,
    {
        let encrypted = self.should_encrypt(peer, use_tls);
        match send(encrypted).await {
            Ok(value) => Ok(value),
            Err(err)
                if !use_tls
                    && !encrypted
                    && Self::is_decrypt_fail(&err)
                    && self.paste_client.can_retry_encrypted_plaintext(peer) =>
            {
                match send(true).await {
                    Ok(value) => {
                        self.paste_client.remember_peer_requires_encrypt_sync(peer);
                        Ok(value)
                    }
                    Err(ClientApiError::EncryptFail) => Err(err),
                    Err(retry_err) => {
                        if PasteClient::should_remember_encrypted_peer_on_retry_error(&retry_err) {
                            self.paste_client.remember_peer_requires_encrypt_sync(peer);
                        }
                        Err(retry_err)
                    }
                }
            }
            Err(err) => Err(err),
        }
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
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let url = address.url_for_tls(PUSH_PREPARE_PATH.trim_start_matches('/'), use_tls);
        self.send_with_encrypt_retry(peer, use_tls, |secure| {
            let headers = request_headers.clone();
            let url = url.clone();
            async move {
                request_json(
                    self.paste_client
                        .post_push_json(
                            paste,
                            Target {
                                app_instance_id: peer,
                                secure,
                            },
                            &url,
                            DEFAULT_TIMEOUT,
                            headers,
                        )
                        .await,
                )
            }
        })
        .await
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
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let url = address.url_for_tls(FILE_PUSH_PATH.trim_start_matches('/'), use_tls);
        let payload = Bytes::from(bytes);
        self.send_with_encrypt_retry(peer, use_tls, |secure| {
            let headers = request_headers.clone();
            let url = url.clone();
            let payload = payload.clone();
            async move {
                request_unit(
                    self.paste_client
                        .post_binary_bytes(
                            payload,
                            "application/octet-stream",
                            Target {
                                app_instance_id: peer,
                                secure,
                            },
                            &url,
                            self.chunk_timeout,
                            headers,
                        )
                        .await,
                )
            }
        })
        .await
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
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let url = address.url_for_tls(PUSH_PREPARE_PATH.trim_start_matches('/'), use_tls);
        self.send_with_encrypt_retry(peer, use_tls, |secure| {
            let headers = request_headers.clone();
            let url = url.clone();
            async move {
                request_unit(
                    self.paste_client
                        .post_push_json(
                            paste,
                            Target {
                                app_instance_id: peer,
                                secure,
                            },
                            &url,
                            NOTIFY_TIMEOUT,
                            headers,
                        )
                        .await,
                )
            }
        })
        .await
    }

    pub async fn complete_push(
        &self,
        session: &PushPrepareResponse,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<PushCompleteResponse> {
        let request_headers = session_headers(session)?;
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let url = address.url_for_tls(PUSH_COMPLETE_PATH.trim_start_matches('/'), use_tls);
        self.send_with_encrypt_retry(peer, use_tls, |secure| {
            let headers = request_headers.clone();
            let url = url.clone();
            async move {
                request_json(
                    self.paste_client
                        .post_binary_bytes(
                            Bytes::new(),
                            "application/json",
                            Target {
                                app_instance_id: peer,
                                secure,
                            },
                            &url,
                            COMPLETE_TIMEOUT,
                            headers,
                        )
                        .await,
                )
            }
        })
        .await
    }

    pub async fn push_icon(
        &self,
        source: &str,
        bytes: Vec<u8>,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<()> {
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let mut url = Url::parse(&address.url_for_tls(ICON_PUSH_PREFIX.trim_matches('/'), use_tls))
            .map_err(|error| {
                ClientApiError::with_code(Code::PUSH_CHUNK_UPLOAD_FAIL, error.to_string())
            })?;
        url.path_segments_mut()
            .map_err(|()| {
                ClientApiError::with_code(Code::PUSH_CHUNK_UPLOAD_FAIL, "Invalid icon URL")
            })?
            .push(source);
        let url = url.to_string();
        let payload = Bytes::from(bytes);
        self.send_with_encrypt_retry(peer, use_tls, |secure| {
            let url = url.clone();
            let payload = payload.clone();
            async move {
                request_unit(
                    self.paste_client
                        .post_binary_bytes(
                            payload,
                            "application/octet-stream",
                            Target {
                                app_instance_id: peer,
                                secure,
                            },
                            &url,
                            ICON_TIMEOUT,
                            HeaderMap::new(),
                        )
                        .await,
                )
            }
        })
        .await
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
