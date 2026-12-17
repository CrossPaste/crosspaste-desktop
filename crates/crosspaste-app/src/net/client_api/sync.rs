//! Port of Kotlin `SyncClientApi`: `syncInfo`, `heartbeat`, `showPairingCode`, and the exit
//! and removal notices. The v1/v2 trust calls come with the v2 fallback.

use std::net::SocketAddr;
use std::sync::Arc;

use crosspaste_core::dto::sync::{
    AuthenticatedControlRequest, ControlChallenge, ControlOperation, SyncInfo,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::SecureMessageProcessor;

use super::{ClientApiError, ClientApiResult, check_response, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::sync_api::{
    ENDPOINT_PROOF_PREFIX, VersionRelation, endpoint_proof_message, parse_version_relation,
};

pub struct SyncClientApi {
    paste_client: Arc<PasteClient>,
}

impl SyncClientApi {
    pub fn new(paste_client: Arc<PasteClient>) -> Self {
        Self { paste_client }
    }

    /// The peer's app and endpoint description.
    pub async fn sync_info(&self, to: &HostAndPort) -> ClientApiResult<SyncInfo> {
        self.sync_info_with_remote_addr(to)
            .await
            .map(|(info, _)| info)
    }

    /// Fetches `/sync/syncInfo` along with the remote socket address that answered the request.
    /// Uses TLS-First (`https://`) with automatic fallback to `http://` for legacy v3 peers.
    pub async fn sync_info_with_remote_addr(
        &self,
        to: &HostAndPort,
    ) -> ClientApiResult<(SyncInfo, Option<SocketAddr>)> {
        let sent = self
            .paste_client
            .get_tls_first(
                reqwest::header::HeaderMap::new(),
                to,
                "sync/syncInfo",
                DEFAULT_TIMEOUT,
            )
            .await
            .map(|(response, _)| response);
        let response = check_response(sent)?;
        let remote_addr = response.remote_addr;
        let info = serde_json::from_slice(&response.body).map_err(|e| {
            tracing::error!("request error: {}: {e}", response.url);
            ClientApiError::UnknownError
        })?;
        Ok((info, remote_addr))
    }

    /// Checks that the peer still trusts this device. With `sync_info`, the heartbeat also
    /// tells the peer this device's current addresses, encrypted (the decryption is what
    /// proves the sender); otherwise it is a plain GET. `None` when the peer's answer is not
    /// a version.
    pub async fn heartbeat(
        &self,
        sync_info: Option<&SyncInfo>,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<Option<VersionRelation>> {
        self.heartbeat_with_remote_addr(sync_info, target_app_instance_id, to)
            .await
            .map(|(relation, _)| relation)
    }

    /// Same as [`Self::heartbeat`], also returning the remote socket address that answered.
    pub async fn heartbeat_with_remote_addr(
        &self,
        sync_info: Option<&SyncInfo>,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<(Option<VersionRelation>, Option<SocketAddr>)> {
        let use_tls = self.paste_client.peer_uses_tls(target_app_instance_id);
        let sent = match sync_info {
            Some(sync_info) => {
                let target = Target {
                    app_instance_id: target_app_instance_id,
                    secure: !use_tls,
                };
                let url = to.url_for_tls("sync/heartbeat/syncInfo", use_tls);
                self.paste_client
                    .post(sync_info, Some(target), &url, DEFAULT_TIMEOUT)
                    .await
            }
            None => {
                let target = Target {
                    app_instance_id: target_app_instance_id,
                    secure: false,
                };
                let url = to.url_for_tls("sync/heartbeat", use_tls);
                self.paste_client
                    .get(Some(target), &url, DEFAULT_TIMEOUT)
                    .await
            }
        };
        let response = check_response(sent)?;
        let remote_addr = response.remote_addr;
        let version_relation = parse_version_relation(&response.body);
        if version_relation.is_none() {
            tracing::warn!(
                "heartbeat response is not a valid version int: '{}'",
                String::from_utf8_lossy(&response.body)
            );
        }
        Ok((version_relation, remote_addr))
    }

    /// Verify a fresh proof from an HTTP endpoint using the current pairing key.
    pub async fn verify_endpoint(
        &self,
        peer: &str,
        to: &HostAndPort,
        key: &SecureMessageProcessor,
    ) -> bool {
        let nonce = uuid::Uuid::new_v4();
        let path = format!("{}{nonce}", ENDPOINT_PROOF_PREFIX.trim_start_matches('/'));
        let Ok(url) = self.paste_client.peer_url(peer, to, &path).parse() else {
            return false;
        };
        let target = Target {
            app_instance_id: peer,
            secure: false,
        };
        self.paste_client
            .get_bounded(target, url, DEFAULT_TIMEOUT, 32)
            .await
            .is_ok_and(|response| {
                response.status == reqwest::StatusCode::OK
                    && key.verify_authentication(
                        &endpoint_proof_message(self.paste_client.app_instance_id(), peer, nonce),
                        &response.body,
                    )
            })
    }

    /// Asks the peer to show its pairing code, which also opens its acceptance window.
    /// Uses TLS-First (`https://`) with automatic fallback to `http://` for legacy v3 peers.
    pub async fn show_pairing_code(&self, to: &HostAndPort) -> ClientApiResult<()> {
        let sent = self
            .paste_client
            .get_tls_first(
                reqwest::header::HeaderMap::new(),
                to,
                "sync/showPairingCode",
                DEFAULT_TIMEOUT,
            )
            .await
            .map(|(response, _)| response);
        request_unit(sent)
    }

    /// Tells a paired peer this device is going offline.
    pub async fn notify_exit(
        &self,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<()> {
        self.notify_control(
            target_app_instance_id,
            ControlOperation::NotifyExit,
            "notifyExit",
            to,
        )
        .await
    }

    /// Tells a paired peer this device removed it, so it forgets this device too.
    pub async fn notify_remove(
        &self,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<()> {
        self.notify_control(
            target_app_instance_id,
            ControlOperation::NotifyRemove,
            "notifyRemove",
            to,
        )
        .await
    }

    /// Fetches a challenge, then sends the notice encrypted with it. A peer without the
    /// challenge route gets the old unauthenticated GET instead.
    async fn notify_control(
        &self,
        target_app_instance_id: &str,
        operation: ControlOperation,
        legacy_path: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<()> {
        let use_tls = self.paste_client.peer_uses_tls(target_app_instance_id);
        let challenge_url = to.url_for_tls("sync/control/challenge", use_tls);
        let plain = Target {
            app_instance_id: target_app_instance_id,
            secure: false,
        };
        let challenge: ClientApiResult<ControlChallenge> = request_json(
            self.paste_client
                .get(Some(plain), &challenge_url, DEFAULT_TIMEOUT)
                .await,
        );
        match challenge {
            Ok(challenge) => {
                let request = AuthenticatedControlRequest {
                    challenge_id: challenge.id,
                    challenge_nonce: challenge.nonce,
                    target_app_instance_id: target_app_instance_id.to_owned(),
                    operation,
                };
                let secure = Target {
                    app_instance_id: target_app_instance_id,
                    secure: !use_tls,
                };
                let url = to.url_for_tls(&format!("sync/control/{legacy_path}"), use_tls);
                request_unit(
                    self.paste_client
                        .post(&request, Some(secure), &url, DEFAULT_TIMEOUT)
                        .await,
                )
            }
            Err(ClientApiError::Failure(fail))
                if !use_tls && fail.error_code == StandardErrorCode::NOT_FOUND_API.code() =>
            {
                let url = to.url(&format!("sync/{legacy_path}"));
                request_unit(self.paste_client.get(None, &url, DEFAULT_TIMEOUT).await)
            }
            Err(error) => Err(error),
        }
    }
}
