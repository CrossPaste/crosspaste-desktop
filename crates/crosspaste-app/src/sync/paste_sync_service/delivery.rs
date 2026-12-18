//! Outbound paste delivery: local fan-out with bounded retries, direct send, HTTP-to-WebSocket
//! reverse-channel failover caching, and error classification helpers.

use std::collections::{BTreeSet, HashSet};

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use reqwest::header::{HeaderMap, HeaderValue};

use crate::concurrency::lock;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_unit};
use crate::net::paste_client::Target;
use crate::net::sync_api::VersionRelation;
use crate::net::ws::is_ws_payload_too_large;
use crate::sync::paste_sync_queue::LocalSync;
use crate::sync::sync_manager::SyncManager;

use super::{MAX_RELAY_IDS, PasteSyncService, RELAY_SEEN_HEADER};

const MAX_SYNC_ATTEMPTS: usize = 3;

impl PasteSyncService {
    pub(super) async fn sync_local(&self, job: LocalSync) -> ClientApiResult<()> {
        let Some(manager) = self.sync_manager.as_ref() else {
            return Ok(());
        };
        let dao = self.dao.clone();
        let paste_id = job.paste_id;
        let paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
            .await
            .map_err(storage_error)?
            .map_err(storage_error)?;
        let Some(paste) = paste.filter(|paste| !paste.remote) else {
            return Ok(());
        };
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Ok(());
        }
        let mut pending =
            self.eligible_local_targets(manager, &paste, job.target_app_instance_ids.as_ref());
        if pending.is_empty() {
            return Ok(());
        }
        // Every candidate of this round counts as seen, including ones reached in an earlier
        // attempt, so a receiver never relays back to them (Kotlin `SyncPasteTaskExecutor`).
        let mut seen = BTreeSet::new();
        seen.insert(self.local_id.clone());
        seen.extend(pending.iter().map(|peer| peer.app_instance_id.clone()));
        if seen.len() > MAX_RELAY_IDS {
            return Ok(());
        }
        let seen: Vec<_> = seen.into_iter().collect();

        for attempt in 0..MAX_SYNC_ATTEMPTS {
            let sends = std::mem::take(&mut pending).into_iter().map(|peer| {
                let paste = &paste;
                let seen = &seen;
                async move {
                    let result = self.send(paste, &peer, seen).await;
                    (peer.app_instance_id, result)
                }
            });
            use futures_util::StreamExt;
            let results: Vec<_> = futures_util::stream::iter(sends)
                .buffer_unordered(4)
                .collect()
                .await;

            let mut retriable_ids = Vec::new();
            for (peer_id, result) in results {
                if let Err(error) = result {
                    if is_non_retriable(&error) {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            ?error,
                            "Local paste sync rejected (non-retriable)"
                        );
                    } else {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            attempt = attempt + 1,
                            ?error,
                            "Local paste sync failed"
                        );
                        retriable_ids.push(peer_id);
                    }
                }
            }

            if retriable_ids.is_empty() || attempt + 1 >= MAX_SYNC_ATTEMPTS {
                break;
            }
            if !self.retry_base_delay.is_zero() {
                tokio::time::sleep(self.retry_base_delay * (1 << attempt)).await;
            }
            // Stop retrying if the user deleted the row while waiting.
            let dao = self.dao.clone();
            let still_present =
                tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
                    .await
                    .map_err(storage_error)?
                    .map_err(storage_error)?
                    .is_some();
            if !still_present {
                break;
            }
            let failed_set: HashSet<_> = retriable_ids.into_iter().collect();
            pending = self.eligible_local_targets(manager, &paste, Some(&failed_set));
            if pending.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn eligible_local_targets(
        &self,
        manager: &SyncManager,
        paste: &PasteData,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<SyncRuntimeInfo> {
        let is_file = paste.is_file_type();
        manager
            .get_sync_handlers()
            .into_values()
            .filter_map(|handler| {
                let info = handler.current_sync_runtime_info();
                is_eligible_local_target(
                    &self.local_id,
                    &info,
                    handler.current_version_relation(),
                    is_file,
                    allowed,
                )
                .then_some(info)
            })
            .collect()
    }

    pub async fn send_local(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        let dao = self.dao.clone();
        let peers = self.peers.clone();
        let peer_id = peer.to_owned();
        let (paste, info) = tokio::task::spawn_blocking(move || {
            Ok::<_, crosspaste_storage::Error>((
                dao.get_loaded_paste_data(paste_id)?,
                peers.get_sync_runtime_info(&peer_id)?,
            ))
        })
        .await
        .map_err(storage_error)?
        .map_err(storage_error)?;
        let info = info.ok_or_else(|| fail(Code::NOT_FOUND_APP_INSTANCE_ID))?;
        let paste = paste
            .filter(|paste| !paste.remote)
            .ok_or_else(|| fail(Code::SYNC_PASTE_NOT_FOUND_DATA))?;
        if paste.is_file_type()
            || paste
                .appear_items()
                .any(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)))
        {
            return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
        }
        if !self.live_paste_sync_config().allows_paste(&paste) {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_APP));
        }
        self.send(&paste, &info, &[self.local_id.clone(), peer.to_owned()])
            .await
    }

    pub(super) async fn send(
        &self,
        paste: &PasteData,
        peer: &SyncRuntimeInfo,
        seen: &[String],
    ) -> ClientApiResult<()> {
        if !peer.allow_send {
            return Err(fail(Code::SYNC_NOT_ALLOW_SEND_BY_USER));
        }
        if peer.connect_state != sync_state::CONNECTED {
            return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
        }
        let id = &peer.app_instance_id;
        let is_extension = peer.platform.is_extension();
        if paste.remote && paste.is_file_type() {
            if is_extension {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            }
            let Some(address) = http_address(peer) else {
                return Err(fail(Code::CANT_GET_SYNC_ADDRESS));
            };
            let Some(file_push) = self.file_push.as_ref() else {
                return Err(fail(Code::SYNC_PASTE_NOT_FOUND_RESOURCE));
            };
            file_push
                .push_files_with_seen(paste.clone(), id, &address, seen)
                .await?;
            return Ok(());
        }
        if !is_extension && let Some(address) = http_address(peer) {
            return self
                .send_to_host_with_ws_fallback(paste, id, address, seen)
                .await;
        }
        let seen = if is_extension {
            Vec::new()
        } else {
            seen.to_vec()
        };
        self.sessions
            .send_paste(id, paste, seen, self.live_encrypt(), is_extension)
            .await
    }

    async fn send_to_host_with_ws_fallback(
        &self,
        paste: &PasteData,
        id: &str,
        address: HostAndPort,
        seen: &[String],
    ) -> ClientApiResult<()> {
        let mut skip_ws_fallback = false;
        if self.has_valid_reverse_channel_cache(id, &address) {
            match self
                .sessions
                .send_paste(id, paste, seen.to_vec(), self.live_encrypt(), false)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) if is_ws_payload_too_large(&error) => {
                    tracing::debug!(
                        peer = id,
                        %address,
                        "Paste exceeds WebSocket payload limit on cached reverse channel; falling back to HTTP"
                    );
                    self.clear_reverse_channel_endpoint(id);
                    skip_ws_fallback = true;
                }
                Err(error) if is_ws_transport_unavailable(&error) => {
                    tracing::debug!(
                        peer = id,
                        %address,
                        ?error,
                        "Cached WebSocket reverse channel unavailable; falling back to HTTP"
                    );
                    self.clear_reverse_channel_endpoint(id);
                }
                Err(error) => {
                    // Explicit peer reply (retriable temporary error or terminal rejection):
                    // surface it directly instead of stalling on a known-unreachable HTTP host.
                    return Err(error);
                }
            }
        }

        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&seen.join(",")) {
            headers.insert(RELAY_SEEN_HEADER, value);
        }
        let use_tls = self.client.peer_uses_tls(id);
        let response = self
            .client
            .post_json(
                paste,
                Some(Target {
                    app_instance_id: id,
                    secure: !use_tls && self.live_encrypt(),
                }),
                &address.url_for_tls("sync/paste", use_tls),
                self.http_send_timeout,
                headers,
                Some(16 * 1024),
            )
            .await;
        if response
            .as_ref()
            .is_ok_and(|response| response.status == reqwest::StatusCode::UNPROCESSABLE_ENTITY)
        {
            self.clear_reverse_channel_endpoint(id);
            return Ok(()); // Kotlin treats a peer's receive policy refusal as settled.
        }
        let http_result = request_unit(response);
        if http_result.is_ok() {
            self.clear_reverse_channel_endpoint(id);
            return Ok(());
        }
        let http_error = http_result.unwrap_err();
        if skip_ws_fallback || !should_fallback_to_websocket(&http_error) {
            return Err(http_error);
        }
        let Some(session_id) = self.sessions.current_session_id(id) else {
            return Err(http_error);
        };
        tracing::info!(
            peer = id,
            %address,
            ?http_error,
            "HTTP send failed, falling back to WebSocket reverse channel"
        );
        match self
            .sessions
            .send_paste(id, paste, seen.to_vec(), self.live_encrypt(), false)
            .await
        {
            Ok(()) => {
                self.record_reverse_channel_endpoint(id, address, session_id);
                Ok(())
            }
            Err(ws_error) if is_ws_transport_unavailable(&ws_error) => Err(http_error),
            Err(ws_error) => Err(ws_error),
        }
    }

    pub(super) fn has_valid_reverse_channel_cache(
        &self,
        peer: &str,
        address: &HostAndPort,
    ) -> bool {
        let current_session = self.sessions.current_session_id(peer);
        let mut cache = lock(&self.reverse_channel_endpoints);
        let matches = cache
            .get(peer)
            .is_some_and(|(cached_address, cached_session)| {
                cached_address == address && current_session == Some(*cached_session)
            });
        if !matches {
            cache.remove(peer);
        }
        matches
    }

    pub(super) fn record_reverse_channel_endpoint(
        &self,
        peer: &str,
        address: HostAndPort,
        session_id: u64,
    ) {
        let current_session = self.sessions.current_session_id(peer);
        if current_session == Some(session_id) {
            lock(&self.reverse_channel_endpoints).insert(peer.to_owned(), (address, session_id));
        }
    }

    fn clear_reverse_channel_endpoint(&self, peer: &str) {
        lock(&self.reverse_channel_endpoints).remove(peer);
    }
}

fn http_address(peer: &SyncRuntimeInfo) -> Option<HostAndPort> {
    let port = u16::try_from(peer.port).ok().filter(|&port| port > 0)?;
    let host = peer
        .connect_host_address
        .as_deref()
        .filter(|host| !host.is_empty())?;
    Some(HostAndPort::new(host, port))
}

pub(super) fn is_eligible_local_target(
    local_id: &str,
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    is_file: bool,
    allowed: Option<&HashSet<String>>,
) -> bool {
    if info.app_instance_id == local_id {
        return false;
    }
    if allowed.is_some_and(|targets| !targets.contains(&info.app_instance_id)) {
        return false;
    }
    if !info.allow_send
        || info.connect_state != sync_state::CONNECTED
        || version_relation != VersionRelation::EqualTo
    {
        return false;
    }
    // Desktop-to-extension file sends are post-first-release work.
    if info.platform.is_extension() && is_file {
        tracing::debug!(
            peer = %info.app_instance_id,
            "Skipping file-type paste sync to browser extension"
        );
        return false;
    }
    true
}

/// Whether a failed HTTP paste send should fall back to an active WebSocket reverse channel.
/// Transport failures and stale-IP identity/key mismatches fall back; explicit receive/send
/// policy refusals do not.
fn should_fallback_to_websocket(http_error: &ClientApiError) -> bool {
    match http_error {
        ClientApiError::ConnectionRefused
        | ClientApiError::RequestTimeout
        | ClientApiError::DecryptFail
        | ClientApiError::UnknownError => true,
        ClientApiError::EncryptFail => false,
        ClientApiError::Failure(fail) => {
            fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
                && fail.error_code != Code::SYNC_PASTE_REJECTED_BY_PEER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_USER.code()
        }
    }
}

fn is_ws_transport_unavailable(error: &ClientApiError) -> bool {
    matches!(
        error,
        ClientApiError::ConnectionRefused | ClientApiError::RequestTimeout
    )
}

/// Kotlin `SyncPasteTaskExecutor.isNonRetriable`: permanent policy, auth, or peer-identity
/// rejections that must not be retried.
pub(super) fn is_non_retriable(error: &ClientApiError) -> bool {
    error.error_code().is_some_and(|code| {
        code == Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
            || code == Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
            || code == Code::DECRYPT_FAIL.code()
            || code == Code::SYNC_PASTE_REJECTED_BY_PEER.code()
            || code == Code::NOT_MATCH_APP_INSTANCE_ID.code()
    })
}

fn fail(code: Code) -> ClientApiError {
    ClientApiError::with_code(code, code.name())
}

pub(super) fn storage_error(error: impl std::fmt::Display) -> ClientApiError {
    ClientApiError::with_code(Code::SYNC_PASTE_ERROR, error.to_string())
}
