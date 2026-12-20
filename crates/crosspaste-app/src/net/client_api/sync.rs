//! Port of Kotlin `SyncClientApi`: `syncInfo`, `heartbeat`, `showPairingCode`, and the exit
//! and removal notices. The v1/v2 trust calls come with the v2 fallback.

use std::net::SocketAddr;
use std::sync::Arc;

use crosspaste_core::dto::sync::{
    AuthenticatedControlRequest, ControlChallenge, ControlOperation, SyncInfo,
};
use crosspaste_core::dto::tls::{
    TLS_BOOTSTRAP_CHALLENGE_PATH, TLS_BOOTSTRAP_CONFIRM_PATH, TlsBootstrapChallengeResponse,
    TlsBootstrapConfirmRequest, TlsBootstrapConfirmResponse,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::tls_bootstrap::{
    TLS_BOOTSTRAP_CHALLENGE_ID_SIZE, TLS_BOOTSTRAP_NONCE_SIZE, TlsBootstrapTranscript,
    compute_client_bootstrap_mac, verify_server_bootstrap_mac,
};
use crosspaste_crypto::{SecureMessageProcessor, SpkiSha256, random_bytes};

use super::{ClientApiError, ClientApiResult, check_response, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::sync_api::{
    ENDPOINT_PROOF_PREFIX, HEADER_MAX_TRANSPORT_VERSION, MAX_TRANSPORT_VERSION, VersionRelation,
    endpoint_proof_message, parse_version_relation,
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
        self.heartbeat_with_details(sync_info, target_app_instance_id, to)
            .await
            .map(|(relation, addr, _)| (relation, addr))
    }

    /// Same as [`Self::heartbeat_with_remote_addr`], also returning the peer's advertised
    /// `X-CrossPaste-Max-Transport-Version` header value when present.
    pub async fn heartbeat_with_details(
        &self,
        sync_info: Option<&SyncInfo>,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<(Option<VersionRelation>, Option<SocketAddr>, Option<i32>)> {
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
        let max_transport_version = response
            .headers
            .get(HEADER_MAX_TRANSPORT_VERSION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<i32>().ok());
        let version_relation = parse_version_relation(&response.body);
        if version_relation.is_none() {
            tracing::warn!(
                "heartbeat response is not a valid version int: '{}'",
                String::from_utf8_lossy(&response.body)
            );
        }
        Ok((version_relation, remote_addr, max_transport_version))
    }

    /// Executes the Protocol v4 2-Step Challenge-Confirm TLS certificate bootstrap with an
    /// existing paired peer, verifying mutual `PeerAuthenticator` HMACs over both real TLS
    /// certificate SPKI fingerprints before atomically persisting the peer's pin and ratcheting
    /// `min_transport_version` to `4`.
    pub async fn bootstrap_tls_pin(
        &self,
        target_app_instance_id: &str,
        to: &HostAndPort,
    ) -> ClientApiResult<SpkiSha256> {
        let secure_store = self.paste_client.secure_store();
        let processor = secure_store
            .get_message_processor(target_app_instance_id)
            .map_err(|e| {
                tracing::error!(
                    peer = %target_app_instance_id,
                    "TLS bootstrap failed loading message processor: {e}"
                );
                ClientApiError::EncryptFail
            })?;

        // Step 1: Unpinned mTLS GET `/sync/tls/bootstrap/challenge` capturing the server SPKI.
        let existing_pin = secure_store
            .get_peer_transport_security(target_app_instance_id)
            .map_err(|_| ClientApiError::UnknownError)?
            .and_then(|entry| entry.pinned_spki_sha256);
        let challenge_url = to.https_url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/'));
        let (challenge_resp, observed_server_spki) = self
            .paste_client
            .get_recording_mtls(target_app_instance_id, &challenge_url, DEFAULT_TIMEOUT)
            .await?;

        // Anti-overwrite & peer-identity guard BEFORE parsing any server response or error:
        // if we already pinned a different certificate for this peer, refuse immediately so a
        // rogue server or stale IP cannot inject spoofed errors (e.g., DECRYPT_FAIL).
        if let Some(existing) = existing_pin
            && existing != observed_server_spki
        {
            tracing::warn!(
                peer = %target_app_instance_id,
                "Refused TLS bootstrap: server certificate does not match existing local pin"
            );
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Server certificate does not match existing peer pin",
            ));
        }

        let challenge: TlsBootstrapChallengeResponse = request_json(Ok(challenge_resp))?;
        if challenge.challenge_id.len() != TLS_BOOTSTRAP_CHALLENGE_ID_SIZE
            || challenge.server_nonce.len() != TLS_BOOTSTRAP_NONCE_SIZE
        {
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Malformed TLS bootstrap challenge",
            ));
        }

        // Step 2: Session-pinned mTLS POST `/sync/tls/bootstrap/confirm` pinned strictly to
        // `observed_server_spki`.
        let client_nonce = random_bytes(TLS_BOOTSTRAP_NONCE_SIZE);
        let local_spki = *secure_store.tls_identity().spki_sha256();
        let transcript = TlsBootstrapTranscript {
            initiator_app_instance_id: self.paste_client.app_instance_id(),
            responder_app_instance_id: target_app_instance_id,
            client_spki_sha256: &local_spki,
            server_spki_sha256: &observed_server_spki,
            challenge_id: &challenge.challenge_id,
            client_nonce: &client_nonce,
            server_nonce: &challenge.server_nonce,
        };
        let client_mac = compute_client_bootstrap_mac(&processor, &transcript);
        let confirm_req = TlsBootstrapConfirmRequest {
            challenge_id: challenge.challenge_id.clone(),
            client_nonce: client_nonce.clone(),
            client_spki_sha256: local_spki.to_vec(),
            client_mac: client_mac.to_vec(),
        };
        let confirm_url = to.https_url(TLS_BOOTSTRAP_CONFIRM_PATH.trim_start_matches('/'));
        let confirm_resp: TlsBootstrapConfirmResponse = request_json(
            self.paste_client
                .post_session_pinned_mtls(
                    &confirm_req,
                    observed_server_spki,
                    Some(target_app_instance_id),
                    reqwest::header::HeaderMap::new(),
                    &confirm_url,
                    DEFAULT_TIMEOUT,
                )
                .await,
        )?;
        if !verify_server_bootstrap_mac(&processor, &transcript, &confirm_resp.server_mac) {
            tracing::warn!(
                peer = %target_app_instance_id,
                "Rejected TLS bootstrap confirm response with invalid serverMac"
            );
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Invalid server TLS bootstrap MAC",
            ));
        }

        secure_store
            .save_peer_tls_pin(
                target_app_instance_id,
                &observed_server_spki,
                MAX_TRANSPORT_VERSION,
            )
            .map_err(|e| {
                tracing::error!(
                    peer = %target_app_instance_id,
                    "Failed to persist peer TLS pin after bootstrap: {e}"
                );
                ClientApiError::with_code(
                    StandardErrorCode::UNTRUSTED_IDENTITY,
                    "Failed to persist peer TLS pin",
                )
            })?;
        tracing::info!(
            peer = %target_app_instance_id,
            min_transport_version = MAX_TRANSPORT_VERSION,
            "Completed client TLS bootstrap and pinned peer certificate"
        );
        Ok(observed_server_spki)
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
