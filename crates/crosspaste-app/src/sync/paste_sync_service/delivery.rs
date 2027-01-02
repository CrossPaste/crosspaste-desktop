//! Outbound paste delivery execution: local fan-out with bounded retries, direct send, and
//! HTTP-to-WebSocket reverse-channel failover.
//!
//! Pure target eligibility, channel routing, retry backoff, and error-classification policies
//! live in [`super::policy`].

use std::collections::HashSet;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_storage::sync::SyncRuntimeInfo;
use reqwest::header::{HeaderMap, HeaderValue};

use crate::concurrency::lock;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_unit};
use crate::net::paste_client::Target;
use crate::sync::paste_sync_queue::LocalSync;
use crate::sync::sync_manager::SyncManager;
use crate::sync::target_planner::{
    LanPeerCandidate, ManualSendKind, PlannedLanSync, SyncTargetPlanner, TargetSelection,
};

use super::policy::{
    CachedWsFailureAction, DeliveryRoute, HttpFailureAction, LocalBatchOutcome,
    classify_cached_ws_failure, decide_http_send_failure, evaluate_local_batch_results,
    is_non_retriable, select_delivery_route, select_ws_fallback_error,
};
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
        let Some(paste) = paste else {
            return Ok(());
        };
        let sync_config = self.live_paste_sync_config();
        let initial_plan =
            self.plan_local_targets(manager, &paste, &sync_config, &job.target_selection, None);
        let mut pending = initial_plan.targets;
        if pending.is_empty() {
            return Ok(());
        }
        tracing::debug!(
            paste_id,
            paste_type = paste.paste_type,
            target_count = pending.len(),
            "Starting local paste sync fan-out"
        );
        // Every candidate of this round counts as seen, including ones reached in an earlier
        // attempt, so a receiver never relays back to them (Kotlin `SyncPasteTaskExecutor`).
        let Some(seen) = initial_plan.outgoing_seen else {
            return Ok(());
        };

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

            for (peer_id, result) in &results {
                if let Err(error) = result {
                    if is_non_retriable(error) {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            ?error,
                            "Local paste sync rejected (non-retriable)"
                        );
                    } else if attempt + 1 >= MAX_SYNC_ATTEMPTS {
                        tracing::warn!(
                            paste_id,
                            peer = %peer_id,
                            attempts = MAX_SYNC_ATTEMPTS,
                            ?error,
                            "Local paste sync failed after max retries"
                        );
                    } else {
                        tracing::debug!(
                            paste_id,
                            peer = %peer_id,
                            attempt = attempt + 1,
                            ?error,
                            "Local paste sync failed; will retry"
                        );
                    }
                }
            }

            let LocalBatchOutcome::RetryAfter {
                delay,
                failed_peer_ids,
            } = evaluate_local_batch_results(
                &results,
                attempt,
                MAX_SYNC_ATTEMPTS,
                self.retry_base_delay,
            )
            else {
                break;
            };
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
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
            let retry_config = self.live_paste_sync_config();
            pending = self
                .plan_local_targets(
                    manager,
                    &paste,
                    &retry_config,
                    &job.target_selection,
                    Some(&failed_peer_ids),
                )
                .targets;
            if pending.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn plan_local_targets(
        &self,
        manager: &SyncManager,
        paste: &PasteData,
        sync_config: &crate::config::PasteSyncConfig,
        selection: &TargetSelection,
        retry_target_ids: Option<&HashSet<String>>,
    ) -> PlannedLanSync {
        if !SyncTargetPlanner::allows_local_sync(paste, sync_config, selection) {
            return PlannedLanSync::empty();
        }
        let is_file = paste.is_file_type();
        let snapshots: Vec<(SyncRuntimeInfo, crate::net::sync_api::VersionRelation)> = manager
            .get_sync_handlers()
            .into_values()
            .map(|handler| {
                let info = handler.current_sync_runtime_info();
                if info.platform.is_extension() && is_file {
                    tracing::debug!(
                        peer = %info.app_instance_id,
                        "Skipping file-type paste sync to browser extension"
                    );
                }
                (info, handler.current_version_relation())
            })
            .collect();
        let candidates: Vec<LanPeerCandidate<'_>> = snapshots
            .iter()
            .map(|(info, version_relation)| LanPeerCandidate {
                info,
                version_relation: *version_relation,
            })
            .collect();
        SyncTargetPlanner::plan_local_sync(
            &self.local_id,
            paste,
            sync_config,
            selection,
            retry_target_ids,
            &candidates,
            MAX_RELAY_IDS,
        )
    }

    pub async fn send_local(&self, paste_id: i64, peer: &str) -> ClientApiResult<()> {
        self.send_local_with_policy(paste_id, peer, true).await
    }

    pub async fn send_local_with_policy(
        &self,
        paste_id: i64,
        peer: &str,
        override_auto_sync_filters: bool,
    ) -> ClientApiResult<()> {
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
        // Explicit human manual sends override auto-sync content-type and file-size filters
        // (`#5472`); unauthenticated MCP callers pass `override_auto_sync_filters = false` to
        // enforce live sync policy (`#5505`). Per-device `allow_send` and `CONNECTED` state
        // remain enforced by `SyncTargetPlanner`.
        let selection = TargetSelection::explicit_or_none([peer.to_owned()]);
        let sync_policy = (!override_auto_sync_filters).then(|| self.live_paste_sync_config());
        let planned = SyncTargetPlanner::plan_manual_send_with_policy(
            &self.local_id,
            paste.as_ref(),
            info.as_ref(),
            &selection,
            ManualSendKind::NonFile,
            sync_policy.as_ref(),
        )
        .map_err(fail)?;
        tracing::info!(
            paste_id,
            peer,
            paste_type = planned.paste.paste_type,
            "Sending paste to peer"
        );
        self.send(planned.paste, planned.peer, &planned.outgoing_seen)
            .await
    }

    pub(super) async fn send(
        &self,
        paste: &PasteData,
        peer: &SyncRuntimeInfo,
        seen: &[String],
    ) -> ClientApiResult<()> {
        let id = &peer.app_instance_id;
        let outbound: std::borrow::Cow<'_, PasteData> = if !paste.is_file_type()
            && paste.paste_collection.paste_items.iter().any(|item| {
                matches!(
                    item,
                    crosspaste_core::paste::PasteItem::Files(_)
                        | crosspaste_core::paste::PasteItem::Images(_)
                )
            }) {
            let mut sanitized = paste.clone();
            crate::sync::paste_receive::strip_unsyncable_file_companions(&mut sanitized);
            std::borrow::Cow::Owned(sanitized)
        } else {
            std::borrow::Cow::Borrowed(paste)
        };
        let paste = outbound.as_ref();
        match select_delivery_route(
            paste.remote,
            paste.is_file_type(),
            peer,
            self.file_push.is_some(),
        ) {
            DeliveryRoute::Reject(code) => Err(fail(code)),
            DeliveryRoute::FilePush { address } => {
                self.file_push
                    .as_ref()
                    .expect("file_push checked by select_delivery_route")
                    .push_files_with_seen(paste.clone(), id, &address, seen)
                    .await?;
                Ok(())
            }
            DeliveryRoute::HttpWithWsFallback { address } => {
                self.send_to_host_with_ws_fallback(paste, id, address, seen)
                    .await
            }
            DeliveryRoute::WebSocketDirect { is_extension } => {
                let seen = if is_extension {
                    Vec::new()
                } else {
                    seen.to_vec()
                };
                self.sessions
                    .send_paste(
                        id,
                        paste,
                        seen,
                        self.should_encrypt_for_peer(id),
                        is_extension,
                    )
                    .await
            }
        }
    }

    fn should_encrypt_for_peer(&self, peer: &str) -> bool {
        self.live_encrypt() || self.client.peer_requires_encrypt_sync(peer)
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
                .send_paste(
                    id,
                    paste,
                    seen.to_vec(),
                    self.should_encrypt_for_peer(id),
                    false,
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) => match classify_cached_ws_failure(&error) {
                    CachedWsFailureAction::FallbackToHttp {
                        skip_ws_fallback: skip,
                    } => {
                        tracing::debug!(
                            peer = id,
                            %address,
                            ?error,
                            skip_ws_fallback = skip,
                            "Cached WebSocket reverse channel unusable; falling back to HTTP"
                        );
                        self.clear_reverse_channel_endpoint(id);
                        skip_ws_fallback = skip;
                    }
                    CachedWsFailureAction::SurfaceError => {
                        // Explicit peer reply (retriable temporary error or terminal rejection):
                        // surface it directly instead of stalling on a known-unreachable HTTP host.
                        return Err(error);
                    }
                },
            }
        }

        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&seen.join(",")) {
            headers.insert(RELAY_SEEN_HEADER, value);
        }
        let use_tls = self.client.peer_uses_tls(id);
        let url = address.url_for_tls("sync/paste", use_tls);
        let encrypted = !use_tls && self.should_encrypt_for_peer(id);
        let send_http = |secure: bool| {
            let headers = headers.clone();
            let url = url.clone();
            async move {
                let response = self
                    .client
                    .post_json(
                        paste,
                        Some(Target {
                            app_instance_id: id,
                            secure,
                        }),
                        &url,
                        self.http_send_timeout,
                        headers,
                        Some(16 * 1024),
                    )
                    .await;
                if response.as_ref().is_ok_and(|response| {
                    response.status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
                }) {
                    // Kotlin treats a peer's receive policy refusal as settled.
                    return Ok(());
                }
                request_unit(response)
            }
        };

        let http_error = match send_http(encrypted).await {
            Ok(()) => {
                self.clear_reverse_channel_endpoint(id);
                return Ok(());
            }
            Err(err)
                if !use_tls
                    && !encrypted
                    && err.error_code() == Some(Code::DECRYPT_FAIL.code())
                    && self.client.can_retry_encrypted_plaintext(id) =>
            {
                // Receiver may have `enableEncryptSync` enabled while ours is off (`#5355`):
                // retry once with application-layer encryption and cache the peer on success.
                match send_http(true).await {
                    Ok(()) => {
                        self.client.remember_peer_requires_encrypt_sync(id);
                        self.clear_reverse_channel_endpoint(id);
                        return Ok(());
                    }
                    Err(ClientApiError::EncryptFail) => err,
                    Err(retry_err) => {
                        if crate::net::paste_client::PasteClient::should_remember_encrypted_peer_on_retry_error(&retry_err) {
                            self.client.remember_peer_requires_encrypt_sync(id);
                        }
                        retry_err
                    }
                }
            }
            Err(err) => err,
        };
        let session_id = match decide_http_send_failure(
            &http_error,
            skip_ws_fallback,
            self.sessions.current_session_id(id),
        ) {
            HttpFailureAction::FallbackToWs { session_id } => session_id,
            HttpFailureAction::ReturnHttpError => return Err(http_error),
        };
        tracing::info!(
            peer = id,
            %address,
            ?http_error,
            "HTTP send failed, falling back to WebSocket reverse channel"
        );
        match self
            .sessions
            .send_paste(
                id,
                paste,
                seen.to_vec(),
                self.should_encrypt_for_peer(id),
                false,
            )
            .await
        {
            Ok(()) => {
                self.record_reverse_channel_endpoint(id, address, session_id);
                Ok(())
            }
            Err(ws_error) => Err(select_ws_fallback_error(http_error, ws_error)),
        }
    }

    pub(super) fn has_valid_reverse_channel_cache(
        &self,
        peer: &str,
        address: &HostAndPort,
    ) -> bool {
        let current_session = self.sessions.current_session_id(peer);
        lock(&self.reverse_channel_endpoints).is_valid_and_prune(peer, address, current_session)
    }

    pub(super) fn record_reverse_channel_endpoint(
        &self,
        peer: &str,
        address: HostAndPort,
        session_id: u64,
    ) {
        let current_session = self.sessions.current_session_id(peer);
        lock(&self.reverse_channel_endpoints).record_if_matching(
            peer,
            address,
            session_id,
            current_session,
        );
    }

    fn clear_reverse_channel_endpoint(&self, peer: &str) {
        lock(&self.reverse_channel_endpoints).clear(peer);
    }
}

fn fail(code: Code) -> ClientApiError {
    ClientApiError::with_code(code, code.name())
}

pub(super) fn storage_error(error: impl std::fmt::Display) -> ClientApiError {
    ClientApiError::with_code(Code::SYNC_PASTE_ERROR, error.to_string())
}
