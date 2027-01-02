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
use crate::device::is_same_app_instance_id;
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
    /// Uses TLS-First (`https://`) with automatic fallback to `http://` for legacy v3 peers,
    /// while refusing plaintext responses that claim an already-ratcheted Protocol v4 peer.
    pub async fn sync_info_with_remote_addr(
        &self,
        to: &HostAndPort,
    ) -> ClientApiResult<(SyncInfo, Option<SocketAddr>)> {
        self.sync_info_for_peer(to, None, false).await
    }

    /// Fetches `/sync/syncInfo` for an optional expected peer. When `target_app_instance_id` is
    /// already ratcheted to Protocol v4 TLS, probes over pinned mTLS with zero plaintext
    /// fallback; only when `allow_unpinned_tls_on_pin_mismatch` is `true` (during `UNVERIFIED`
    /// re-verification) retries over anonymous TLS 1.3 after a [`ClientApiError::TlsPinMismatch`].
    pub async fn sync_info_for_peer(
        &self,
        to: &HostAndPort,
        target_app_instance_id: Option<&str>,
        allow_unpinned_tls_on_pin_mismatch: bool,
    ) -> ClientApiResult<(SyncInfo, Option<SocketAddr>)> {
        let (sent, used_tls) = if let Some(peer_id) = target_app_instance_id
            && self.paste_client.peer_uses_tls(peer_id)
        {
            let https_url = to.https_url("sync/syncInfo");
            let target = Target {
                app_instance_id: peer_id,
                secure: false,
            };
            match self
                .paste_client
                .get(Some(target), &https_url, DEFAULT_TIMEOUT)
                .await
            {
                Err(ClientApiError::TlsPinMismatch) if allow_unpinned_tls_on_pin_mismatch => {
                    tracing::info!(
                        peer = %peer_id,
                        endpoint = %to,
                        "Pinned /sync/syncInfo hit TLS SPKI pin mismatch during re-verification; retrying over unpinned TLS 1.3"
                    );
                    (
                        self.paste_client
                            .get_unpinned_tls(
                                &https_url,
                                reqwest::header::HeaderMap::new(),
                                false,
                                DEFAULT_TIMEOUT,
                            )
                            .await,
                        true,
                    )
                }
                other => (other, true),
            }
        } else {
            match self
                .paste_client
                .get_tls_first_for_peer(
                    reqwest::header::HeaderMap::new(),
                    to,
                    "sync/syncInfo",
                    target_app_instance_id,
                    DEFAULT_TIMEOUT,
                )
                .await
            {
                Ok((response, used_tls)) => (Ok(response), used_tls),
                Err(err) => (Err(err), false),
            }
        };
        let response = check_response(sent)?;
        let remote_addr = response.remote_addr;
        let info: SyncInfo = serde_json::from_slice(&response.body).map_err(|e| {
            tracing::error!("request error: {}: {e}", response.url);
            ClientApiError::UnknownError
        })?;
        // Defense in depth: never accept a plaintext `/sync/syncInfo` response claiming an
        // `appInstanceId` that is already ratcheted to Protocol v4 TLS.
        if !used_tls
            && self
                .paste_client
                .peer_uses_tls(&info.app_info.app_instance_id)
        {
            tracing::warn!(
                peer = %info.app_info.app_instance_id,
                endpoint = %to,
                "Rejected plaintext /sync/syncInfo response for TLS-ratcheted peer"
            );
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Ratcheted peer requires TLS for syncInfo",
            ));
        }
        if let Some(expected_peer_id) = target_app_instance_id
            && info.app_info.app_instance_id != expected_peer_id
        {
            tracing::warn!(
                expected = %expected_peer_id,
                actual = %info.app_info.app_instance_id,
                endpoint = %to,
                "Rejected /sync/syncInfo response with mismatched appInstanceId"
            );
            return Err(ClientApiError::with_code(
                StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
                "syncInfo appInstanceId does not match target peer",
            ));
        }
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
        self.bootstrap_tls_pin_with_override(target_app_instance_id, to, None)
            .await
    }

    /// Same as [`Self::bootstrap_tls_pin`], with an optional `expected_server_spki_override` used
    /// strictly during SPKI pin-mismatch recovery to prove whether the live peer still possesses
    /// our shared ECDH pairing key (certificate rotation) versus wiped/reinstalled (`DECRYPT_FAIL`).
    ///
    /// Both `challenge` and `confirm` are pinned strictly to the candidate override SPKI via
    /// one-shot session-pinned mTLS so unverified SPKIs never enter `PasteClient`'s peer pool.
    pub async fn bootstrap_tls_pin_with_override(
        &self,
        target_app_instance_id: &str,
        to: &HostAndPort,
        expected_server_spki_override: Option<SpkiSha256>,
    ) -> ClientApiResult<SpkiSha256> {
        if target_app_instance_id.is_empty()
            || is_same_app_instance_id(self.paste_client.app_instance_id(), target_app_instance_id)
        {
            return Err(ClientApiError::with_code(
                StandardErrorCode::INVALID_PARAMETER,
                "Invalid targetAppInstanceId for TLS bootstrap",
            ));
        }
        let secure_store = self.paste_client.secure_store();
        if let Some(candidate_spki) = expected_server_spki_override {
            match secure_store.find_peer_by_spki_sha256(&candidate_spki) {
                Ok(Some(owner)) if owner != target_app_instance_id => {
                    tracing::warn!(
                        peer = %target_app_instance_id,
                        owner = %owner,
                        "TLS bootstrap aborted: candidate server SPKI already pinned to another peer"
                    );
                    return Err(ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Candidate server SPKI already pinned to another peer",
                    ));
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(
                        peer = %target_app_instance_id,
                        "Failed checking reverse SPKI index before TLS bootstrap: {e}"
                    );
                    return Err(ClientApiError::UnknownError);
                }
            }
        }
        let processor = secure_store
            .get_message_processor(target_app_instance_id)
            .map_err(|e| {
                tracing::error!(
                    peer = %target_app_instance_id,
                    "TLS bootstrap failed loading message processor: {e}"
                );
                ClientApiError::EncryptFail
            })?;

        let existing_security = secure_store
            .get_peer_transport_security(target_app_instance_id)
            .map_err(|_| ClientApiError::UnknownError)?;
        let existing_pin = existing_security
            .as_ref()
            .and_then(|entry| entry.pinned_spki_sha256);
        if expected_server_spki_override.is_none()
            && existing_security
                .as_ref()
                .is_some_and(|entry| entry.min_transport_version >= MAX_TRANSPORT_VERSION)
            && existing_pin.is_none()
        {
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Ratcheted peer is missing pinned SPKI",
            ));
        }

        // Step 1: GET `/sync/tls/bootstrap/challenge`.
        // When rotating/replaying with a candidate or existing pin, pin the TLS handshake itself
        // so a rogue server cannot even receive the HTTP request or inject spoofed errors.
        let challenge_url = to.https_url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/'));
        let (challenge_resp, observed_server_spki) = if let Some(candidate_spki) =
            expected_server_spki_override
        {
            let resp = self
                .paste_client
                .get_session_pinned_mtls(
                    candidate_spki,
                    Some(target_app_instance_id),
                    reqwest::header::HeaderMap::new(),
                    &challenge_url,
                    DEFAULT_TIMEOUT,
                )
                .await?;
            (resp, candidate_spki)
        } else if let Some(existing) = existing_pin {
            let resp = self
                    .paste_client
                    .get_session_pinned_mtls(
                        existing,
                        Some(target_app_instance_id),
                        reqwest::header::HeaderMap::new(),
                        &challenge_url,
                        DEFAULT_TIMEOUT,
                    )
                    .await
                    .map_err(|err| match err {
                        ClientApiError::TlsPinMismatch => {
                            tracing::warn!(
                                peer = %target_app_instance_id,
                                "Refused TLS bootstrap: server certificate does not match existing local pin"
                            );
                            ClientApiError::with_code(
                                StandardErrorCode::UNTRUSTED_IDENTITY,
                                "Server certificate does not match existing peer pin",
                            )
                        }
                        other => other,
                    })?;
            (resp, existing)
        } else {
            let (resp, observed) = self
                .paste_client
                .get_recording_mtls(target_app_instance_id, &challenge_url, DEFAULT_TIMEOUT)
                .await?;
            match secure_store.find_peer_by_spki_sha256(&observed) {
                Ok(Some(owner)) if owner != target_app_instance_id => {
                    tracing::warn!(
                        peer = %target_app_instance_id,
                        owner = %owner,
                        "Refused TLS bootstrap: observed server SPKI already pinned to another peer"
                    );
                    return Err(ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Observed server SPKI already pinned to another peer",
                    ));
                }
                Ok(_) => {}
                Err(_) => return Err(ClientApiError::UnknownError),
            }
            (resp, observed)
        };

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

        if !secure_store
            .exist_crypt_public_key(target_app_instance_id)
            .map_err(|_| ClientApiError::UnknownError)?
        {
            tracing::warn!(
                peer = %target_app_instance_id,
                "TLS bootstrap aborted: peer was unpaired before pin persistence"
            );
            return Err(ClientApiError::EncryptFail);
        }

        let latest_pin = secure_store
            .get_peer_transport_security(target_app_instance_id)
            .map_err(|_| ClientApiError::UnknownError)?
            .and_then(|entry| entry.pinned_spki_sha256);
        let concurrent_pin_conflict = if expected_server_spki_override.is_some() {
            latest_pin.is_some_and(|latest| {
                latest != observed_server_spki && existing_pin.is_none_or(|old| latest != old)
            })
        } else {
            latest_pin.is_some_and(|latest| latest != observed_server_spki)
        };
        if concurrent_pin_conflict {
            tracing::warn!(
                peer = %target_app_instance_id,
                "TLS bootstrap aborted: concurrent pin differs from confirmed SPKI"
            );
            return Err(ClientApiError::with_code(
                StandardErrorCode::UNTRUSTED_IDENTITY,
                "Concurrent peer pin conflict during TLS bootstrap",
            ));
        }
        let store_for_pin = secure_store.clone();
        let peer_for_pin = target_app_instance_id.to_owned();
        let pin_result = tokio::task::spawn_blocking(move || -> Result<(), ClientApiError> {
            match store_for_pin.find_peer_by_spki_sha256(&observed_server_spki) {
                Ok(Some(owner)) if owner != peer_for_pin => {
                    tracing::warn!(
                        peer = %peer_for_pin,
                        owner = %owner,
                        "TLS bootstrap aborted: confirmed SPKI was claimed by another peer"
                    );
                    return Err(ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Server SPKI already pinned to another peer",
                    ));
                }
                Ok(_) => {}
                Err(_) => return Err(ClientApiError::UnknownError),
            }

            store_for_pin
                .save_peer_tls_pin(&peer_for_pin, &observed_server_spki, MAX_TRANSPORT_VERSION)
                .map_err(|e| {
                    tracing::error!(
                        peer = %peer_for_pin,
                        "Failed to persist peer TLS pin after bootstrap: {e}"
                    );
                    ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Failed to persist peer TLS pin",
                    )
                })?;
            Ok(())
        })
        .await
        .map_err(|_| ClientApiError::UnknownError)?;
        pin_result?;
        self.paste_client
            .invalidate_peer_tls_pool(target_app_instance_id);
        tracing::info!(
            peer = %target_app_instance_id,
            min_transport_version = MAX_TRANSPORT_VERSION,
            rotated = expected_server_spki_override.is_some(),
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
        self.show_pairing_code_for_peer(to, None, false).await
    }

    /// Asks `target_app_instance_id` to show its pairing code. For ratcheted Protocol v4 peers,
    /// sends over pinned mTLS with zero plaintext fallback; when
    /// `allow_unpinned_tls_on_pin_mismatch` is `true` (during `UNVERIFIED` re-verification),
    /// retries over anonymous TLS 1.3 after a [`ClientApiError::TlsPinMismatch`].
    pub async fn show_pairing_code_for_peer(
        &self,
        to: &HostAndPort,
        target_app_instance_id: Option<&str>,
        allow_unpinned_tls_on_pin_mismatch: bool,
    ) -> ClientApiResult<()> {
        let sent = if let Some(peer_id) = target_app_instance_id
            && self.paste_client.peer_uses_tls(peer_id)
        {
            let https_url = to.https_url("sync/showPairingCode");
            let target = Target {
                app_instance_id: peer_id,
                secure: false,
            };
            match self
                .paste_client
                .get(Some(target), &https_url, DEFAULT_TIMEOUT)
                .await
            {
                Err(ClientApiError::TlsPinMismatch) if allow_unpinned_tls_on_pin_mismatch => {
                    tracing::info!(
                        peer = %peer_id,
                        endpoint = %to,
                        "Pinned /sync/showPairingCode hit TLS SPKI pin mismatch during re-verification; retrying over unpinned TLS 1.3"
                    );
                    self.paste_client
                        .get_unpinned_tls(
                            &https_url,
                            reqwest::header::HeaderMap::new(),
                            false,
                            DEFAULT_TIMEOUT,
                        )
                        .await
                }
                other => other,
            }
        } else {
            self.paste_client
                .get_tls_first_for_peer(
                    reqwest::header::HeaderMap::new(),
                    to,
                    "sync/showPairingCode",
                    target_app_instance_id,
                    DEFAULT_TIMEOUT,
                )
                .await
                .map(|(response, _)| response)
        };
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
