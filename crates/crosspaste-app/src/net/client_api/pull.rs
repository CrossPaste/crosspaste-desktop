//! Paste-record and file chunk requests from Kotlin `PullClientApi`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX, PullFileRequest};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::file_transfer_limits::MAX_ICON_SIZE;
use reqwest::Url;
use reqwest::header::HeaderMap;

use super::{ClientApiError, ClientApiResult, check_response, request_json};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::plugin::encrypted_http_body::MAX_FILE_PULL_WIRE_BYTES;
use crate::net::response::has_content_type;
use crate::sync::files_index::CHUNK_SIZE;

const CHUNK_TIMEOUT: Duration = Duration::from_secs(50);

pub struct PullClientApi {
    paste_client: Arc<PasteClient>,
    encrypt_sync: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    /// Peers that rejected an unencrypted pull with `DECRYPT_FAIL` because their local
    /// `enableEncryptSync` requires encrypted transport (Kotlin `#5355`). Cached per peer so
    /// subsequent pulls/file chunks skip the plaintext round-trip.
    encrypted_peers: Mutex<HashSet<String>>,
}

impl PullClientApi {
    pub fn new(paste_client: Arc<PasteClient>, encrypt_sync: bool) -> Self {
        Self {
            paste_client,
            encrypt_sync,
            config_manager: None,
            encrypted_peers: Mutex::default(),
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

    fn should_encrypt(&self, peer: &str) -> bool {
        if self.paste_client.peer_uses_tls(peer) {
            return false;
        }
        self.encrypt_sync() || crate::pairing::lock(&self.encrypted_peers).contains(peer)
    }

    fn remember_encrypted_peer(&self, peer: &str) {
        crate::pairing::lock(&self.encrypted_peers).insert(peer.to_owned());
    }

    fn is_decrypt_fail(error: &ClientApiError) -> bool {
        error.error_code() == Some(Code::DECRYPT_FAIL.code())
    }

    async fn send_file_chunk(
        &self,
        request: &PullFileRequest,
        peer: &str,
        address: &HostAndPort,
        secure: bool,
    ) -> ClientApiResult<crate::net::paste_client::PasteResponse> {
        let target = Target {
            app_instance_id: peer,
            secure,
        };
        check_response(
            self.paste_client
                .post_json(
                    request,
                    Some(target),
                    &self.paste_client.peer_url(
                        peer,
                        address,
                        FILE_PULL_PATH.trim_start_matches('/'),
                    ),
                    CHUNK_TIMEOUT,
                    HeaderMap::new(),
                    Some(if target.secure {
                        MAX_FILE_PULL_WIRE_BYTES
                    } else {
                        CHUNK_SIZE
                    }),
                )
                .await,
        )
    }

    pub async fn pull_file_chunk(
        &self,
        request: &PullFileRequest,
        peer: &str,
        address: &HostAndPort,
        expected_size: usize,
    ) -> ClientApiResult<Vec<u8>> {
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let encrypted = self.should_encrypt(peer);
        let response = match self
            .send_file_chunk(request, peer, address, encrypted)
            .await
        {
            Ok(response) => response,
            Err(err) if !use_tls && !encrypted && Self::is_decrypt_fail(&err) => {
                self.remember_encrypted_peer(peer);
                self.send_file_chunk(request, peer, address, true).await?
            }
            Err(err) => return Err(err),
        };
        if !has_content_type(&response.headers, "application/octet-stream") {
            return Err(ClientApiError::with_code(
                Code::PULL_FILE_CHUNK_TASK_FAIL,
                "Expected a binary file chunk",
            ));
        }
        if response.body.len() != expected_size {
            return Err(ClientApiError::with_code(
                Code::PULL_FILE_CHUNK_TASK_FAIL,
                format!(
                    "Expected {expected_size} bytes, received {}",
                    response.body.len()
                ),
            ));
        }
        Ok(response.body)
    }

    pub(crate) async fn pull_icon(
        &self,
        source: &str,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<Vec<u8>> {
        let mut url = Url::parse(&self.paste_client.peer_url(
            peer,
            address,
            ICON_PULL_PREFIX.trim_matches('/'),
        ))
        .map_err(|error| ClientApiError::with_code(Code::PULL_ICON_TASK_FAIL, error.to_string()))?;
        url.path_segments_mut()
            .map_err(|()| ClientApiError::with_code(Code::PULL_ICON_TASK_FAIL, "Invalid icon URL"))?
            .push(source);
        let target = Target {
            app_instance_id: peer,
            secure: self.should_encrypt(peer),
        };
        let limit = MAX_ICON_SIZE as usize;
        // Allow framing overhead from short Kotlin records, as on the file pull route.
        let wire_limit = if target.secure { 2 * limit } else { limit };
        let response = check_response(
            self.paste_client
                .get_bounded(target, url, CHUNK_TIMEOUT, wire_limit)
                .await,
        )?;
        if !has_content_type(&response.headers, "application/octet-stream")
            || !(1..=limit).contains(&response.body.len())
        {
            return Err(ClientApiError::with_code(
                Code::PULL_ICON_TASK_FAIL,
                "Expected a nonempty binary icon within the size limit",
            ));
        }
        Ok(response.body)
    }

    /// The legacy recent window has no timestamp filter. Our receive time has no meaning
    /// in the peer's database, and the same receipt IDs deduplicate the legacy response.
    pub async fn pull_paste_batch(
        &self,
        peer: &str,
        address: &HostAndPort,
        after_id: Option<i64>,
        limit: usize,
    ) -> ClientApiResult<Vec<PasteData>> {
        let path = match after_id {
            Some(id) => format!("pull/pasteBatchById?afterId={id}&limit={limit}"),
            None => format!("pull/pasteBatch?limit={limit}"),
        };
        let use_tls = self.paste_client.peer_uses_tls(peer);
        let url = address.url_for_tls(&path, use_tls);
        let encrypted = self.should_encrypt(peer);
        let first = request_json(
            self.paste_client
                .get(
                    Some(Target {
                        app_instance_id: peer,
                        secure: encrypted,
                    }),
                    &url,
                    DEFAULT_TIMEOUT,
                )
                .await,
        );
        match first {
            Err(err) if !use_tls && !encrypted && Self::is_decrypt_fail(&err) => {
                self.remember_encrypted_peer(peer);
                request_json(
                    self.paste_client
                        .get(
                            Some(Target {
                                app_instance_id: peer,
                                secure: true,
                            }),
                            &url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )
            }
            other => other,
        }
    }
}
