//! Ports of Kotlin `PairingV3Transport` and `PairingV3ClientApi`.
//!
//! The transport only moves DTOs and maps transport failures; every cryptographic check
//! (offer signature, confirmation MACs, receipt) happens in `PairingProtocolV3Service`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingQrIntentV3,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::sync_info_header;
use crosspaste_crypto::SpkiSha256;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use super::{ClientApiError, ClientApiResult, request_json, request_unit};
use crate::net::HostAndPort;
use crate::net::paste_client::{
    DEFAULT_TIMEOUT, PasteClient, PasteResponse, ResolvedProbeTarget, TlsProbeError,
};
use crate::net::sync_info_advertiser::SyncInfoAdvertiser;

/// Port of Kotlin `PairingV3ClientApi.COMMIT_ADVERTISE_TIMEOUT`.
const COMMIT_ADVERTISE_TIMEOUT: Duration = Duration::from_secs(1);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Result of sending a Pairing v3 `intent`, carrying the acceptor's offer and the TLS server
/// certificate SPKI SHA-256 observed on the underlying TLS 1.3 connection when TLS was used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingIntentResponse {
    pub offer: PairingOfferV3,
    pub observed_server_spki: Option<SpkiSha256>,
}

/// The initiator → acceptor calls of pairing v3. Implemented by [`PairingV3ClientApi`] over
/// TLS-First / session-pinned mTLS HTTP; tests route the calls straight into a peer service's
/// `handle_*` methods.
pub trait PairingV3Transport: Send + Sync {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>>;

    fn send_intent_with_tls<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingIntentResponse>> {
        Box::pin(async move {
            let offer = self.send_intent(intent, to).await?;
            Ok(PairingIntentResponse {
                offer,
                observed_server_spki: None,
            })
        })
    }

    fn send_qr_intent<'a>(
        &'a self,
        _intent: &'a PairingQrIntentV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move { Err(ClientApiError::UnknownError) })
    }

    fn send_qr_intent_with_tls<'a>(
        &'a self,
        intent: &'a PairingQrIntentV3,
        to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingIntentResponse>> {
        Box::pin(async move {
            let offer = self.send_qr_intent(intent, to).await?;
            Ok(PairingIntentResponse {
                offer,
                observed_server_spki: None,
            })
        })
    }

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>>;

    fn send_proof_with_tls<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        self.send_proof(proof, to)
    }

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>>;

    fn send_commit_with_tls<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        self.send_commit(commit, to)
    }

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>>;

    fn send_cancel_with_tls<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        self.send_cancel(cancel, to)
    }
}

/// The HTTP transport. Attaches a `crosspaste-sync-info` header to the commit when a
/// [`SyncInfoAdvertiser`] is wired so the acceptor learns this device's address without mDNS.
pub struct PairingV3ClientApi {
    paste_client: Arc<PasteClient>,
    sync_info_advertiser: Option<Arc<SyncInfoAdvertiser>>,
}

impl PairingV3ClientApi {
    pub fn new(paste_client: Arc<PasteClient>) -> Self {
        Self {
            paste_client,
            sync_info_advertiser: None,
        }
    }

    pub fn with_sync_info_advertiser(mut self, advertiser: Arc<SyncInfoAdvertiser>) -> Self {
        self.sync_info_advertiser = Some(advertiser);
        self
    }

    async fn post<T: serde::Serialize>(
        &self,
        message: &T,
        to: &HostAndPort,
        endpoint: &str,
    ) -> ClientApiResult<PasteResponse> {
        self.post_with_headers(message, to, endpoint, HeaderMap::new())
            .await
    }

    async fn post_with_resolved_timeout<T: serde::Serialize>(
        &self,
        message: &T,
        to: &HostAndPort,
        endpoint: &str,
        resolved: &ResolvedProbeTarget,
        timeout: std::time::Duration,
    ) -> ClientApiResult<PasteResponse> {
        let url = to.url(&format!("sync/pairing/v3/{endpoint}"));
        self.paste_client
            .post_json_resolved(message, &url, resolved, timeout, HeaderMap::new())
            .await
    }

    async fn post_with_headers<T: serde::Serialize>(
        &self,
        message: &T,
        to: &HostAndPort,
        endpoint: &str,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        let url = to.url(&format!("sync/pairing/v3/{endpoint}"));
        self.paste_client
            .post_json(message, None, &url, DEFAULT_TIMEOUT, headers, None)
            .await
    }

    /// Prefer the interface(s) on the acceptor's subnet; when none share its subnet, advertise
    /// all currently listened addresses so the acceptor's reachability probe can pick a candidate.
    ///
    /// This commit is already authenticated by the v3 PAKE transcript, so when discovery is
    /// switched off (empty bound selection) we fall back to live interfaces — otherwise a
    /// discovery-off initiator would omit the header and the acceptor would have neither mDNS
    /// nor a pre-registered `SyncInfo` to store the peer or dial back.
    async fn build_commit_advertise_header(&self, to: &HostAndPort) -> Option<String> {
        let advertiser = self.sync_info_advertiser.as_ref()?;
        let all_hosts = advertiser.all_host_info_with_fallback(true);
        if all_hosts.is_empty() {
            return None;
        }
        let subnet_matched: Vec<_> = all_hosts
            .iter()
            .filter(|host_info| host_info.filter(&to.host))
            .cloned()
            .collect();
        let hosts = if subnet_matched.is_empty() {
            all_hosts
        } else {
            subnet_matched
        };
        advertiser
            .build_header_with_timeout(hosts, COMMIT_ADVERTISE_TIMEOUT)
            .await
    }
}

impl PairingV3Transport for PairingV3ClientApi {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move { request_json(self.post(intent, to, "intent").await) })
    }

    fn send_intent_with_tls<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        to: &'a HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingIntentResponse>> {
        Box::pin(async move {
            let https_url = to.https_url("sync/pairing/v3/intent");
            if let Some(spki) = pinned_server_spki {
                let offer = request_json(
                    self.paste_client
                        .post_session_pinned_mtls(
                            intent,
                            spki,
                            None,
                            HeaderMap::new(),
                            &https_url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )?;
                return Ok(PairingIntentResponse {
                    offer,
                    observed_server_spki: Some(spki),
                });
            }
            let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
            let resolved = self
                .paste_client
                .resolve_probe_target(&to.host, to.port, DEFAULT_TIMEOUT)
                .await?;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ClientApiError::RequestTimeout);
            }
            match self
                .paste_client
                .post_recording_mtls_resolved(
                    intent,
                    HeaderMap::new(),
                    &https_url,
                    &resolved,
                    remaining,
                )
                .await
            {
                Ok((response, observed_spki)) => {
                    let offer = request_json(Ok(response))?;
                    Ok(PairingIntentResponse {
                        offer,
                        observed_server_spki: Some(observed_spki),
                    })
                }
                Err(TlsProbeError::FallbackEligible(err)) => {
                    if self
                        .paste_client
                        .peer_uses_tls(&intent.target_app_instance_id)
                    {
                        return Err(err);
                    }
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(ClientApiError::RequestTimeout);
                    }
                    let offer = request_json(
                        self.post_with_resolved_timeout(intent, to, "intent", &resolved, remaining)
                            .await,
                    )?;
                    Ok(PairingIntentResponse {
                        offer,
                        observed_server_spki: None,
                    })
                }
                Err(TlsProbeError::Terminal(err)) => Err(err),
            }
        })
    }

    fn send_qr_intent<'a>(
        &'a self,
        intent: &'a PairingQrIntentV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move { request_json(self.post(intent, to, "qr/intent").await) })
    }

    fn send_qr_intent_with_tls<'a>(
        &'a self,
        intent: &'a PairingQrIntentV3,
        to: &'a HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingIntentResponse>> {
        Box::pin(async move {
            if let Some(spki) = pinned_server_spki {
                // QR URI carried `t` (server TLS SPKI): strictly pin TLS 1.3 on the very first
                // packet with zero plaintext fallback.
                let https_url = to.https_url("sync/pairing/v3/qr/intent");
                let offer = request_json(
                    self.paste_client
                        .post_session_pinned_mtls(
                            intent,
                            spki,
                            None,
                            HeaderMap::new(),
                            &https_url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )?;
                Ok(PairingIntentResponse {
                    offer,
                    observed_server_spki: Some(spki),
                })
            } else {
                if self
                    .paste_client
                    .peer_uses_tls(&intent.target_app_instance_id)
                {
                    tracing::warn!(
                        peer = %intent.target_app_instance_id,
                        "QR v3 intent aborted for ratcheted peer: missing server TLS SPKI"
                    );
                    return Err(ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Ratcheted peer requires TLS SPKI in QR pairing",
                    ));
                }
                let offer = request_json(self.post(intent, to, "qr/intent").await)?;
                Ok(PairingIntentResponse {
                    offer,
                    observed_server_spki: None,
                })
            }
        })
    }

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async move { request_json(self.post(proof, to, "proof").await) })
    }

    fn send_proof_with_tls<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        to: &'a HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async move {
            if let Some(spki) = pinned_server_spki {
                let url = to.https_url("sync/pairing/v3/proof");
                request_json(
                    self.paste_client
                        .post_session_pinned_mtls(
                            proof,
                            spki,
                            None,
                            HeaderMap::new(),
                            &url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )
            } else {
                request_json(self.post(proof, to, "proof").await)
            }
        })
    }

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        self.send_commit_with_tls(commit, to, None)
    }

    fn send_commit_with_tls<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        to: &'a HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        Box::pin(async move {
            let mut headers = HeaderMap::new();
            if let Some(encoded) = self.build_commit_advertise_header(to).await
                && let Ok(value) = HeaderValue::from_str(&encoded)
            {
                headers.insert(HeaderName::from_static(sync_info_header::HEADER), value);
            }
            if let Some(spki) = pinned_server_spki {
                let url = to.https_url("sync/pairing/v3/commit");
                request_json(
                    self.paste_client
                        .post_session_pinned_mtls(
                            commit,
                            spki,
                            None,
                            headers,
                            &url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )
            } else {
                request_json(self.post_with_headers(commit, to, "commit", headers).await)
            }
        })
    }

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async move { request_unit(self.post(cancel, to, "cancel").await) })
    }

    fn send_cancel_with_tls<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        to: &'a HostAndPort,
        pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async move {
            if let Some(spki) = pinned_server_spki {
                let url = to.https_url("sync/pairing/v3/cancel");
                request_unit(
                    self.paste_client
                        .post_session_pinned_mtls(
                            cancel,
                            spki,
                            None,
                            HeaderMap::new(),
                            &url,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                )
            } else {
                request_unit(self.post(cancel, to, "cancel").await)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::net::client_api::ClientApiError;
    use crate::pairing::error_mapping::pairing_v3_error_code_of;
    use crate::secure::SecureStore;
    use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;

    /// One request as the server saw it.
    #[derive(Debug)]
    struct Received {
        request_line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Received {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    /// Serves one HTTP/1.1 request with a canned response and returns what it received.
    async fn serve_once(status: &'static str, body: String) -> (HostAndPort, JoinHandle<Received>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let header_end = loop {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..n]);
                if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let head = String::from_utf8(buffer[..header_end].to_vec()).unwrap();
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap().to_owned();
            let headers: Vec<(String, String)> = lines
                .filter_map(|line| line.split_once(": "))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let length: usize = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.parse().unwrap());
            while buffer.len() < header_end + length {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            Received {
                request_line,
                headers,
                body: buffer[header_end..header_end + length].to_vec(),
            }
        });
        (HostAndPort::new("127.0.0.1", port), task)
    }

    fn api() -> PairingV3ClientApi {
        PairingV3ClientApi::new(Arc::new(PasteClient::new(
            "initiator-app".into(),
            Arc::new(SecureStore::in_memory()),
        )))
    }

    fn cancel() -> PairingCancelV3 {
        PairingCancelV3 {
            session_id: vec![7; 16],
        }
    }

    fn commit() -> PairingCommitV3 {
        PairingCommitV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            commit_mac: vec![3; 32],
        }
    }

    #[tokio::test]
    async fn posts_json_with_the_caller_id_and_decodes_the_response() {
        let ack = PairingCommitAckV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            receipt_mac: vec![4; 32],
        };
        let (to, server) = serve_once("200 OK", serde_json::to_string(&ack).unwrap()).await;
        let result = api().send_commit(&commit(), &to).await;
        assert_eq!(result, Ok(ack));
        let received = server.await.unwrap();
        assert_eq!(
            received.request_line,
            "POST /sync/pairing/v3/commit HTTP/1.1"
        );
        assert_eq!(received.header("appInstanceId"), Some("initiator-app"));
        assert_eq!(received.header("accept-encoding"), Some("identity"));
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(received.body, serde_json::to_vec(&commit()).unwrap());
    }

    #[tokio::test]
    async fn error_response_carries_the_pairing_code() {
        let fail = FailResponse {
            error_code: 3208,
            message: "PAIRING_PIN_EXPIRED".into(),
        };
        let (to, _server) =
            serve_once("400 Bad Request", serde_json::to_string(&fail).unwrap()).await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(error, ClientApiError::Failure(fail));
        assert_eq!(
            pairing_v3_error_code_of(error.error_code().unwrap()),
            Some(PairingV3ErrorCode::PairingPinExpired)
        );
    }

    #[tokio::test]
    async fn unknown_error_code_becomes_unknown_error() {
        let (to, _server) = serve_once(
            "400 Bad Request",
            r#"{"errorCode":9999,"message":"x"}"#.into(),
        )
        .await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(
            error.error_code(),
            Some(StandardErrorCode::UNKNOWN_ERROR.code())
        );
    }

    #[tokio::test]
    async fn not_found_is_not_found_api() {
        let (to, _server) = serve_once("404 Not Found", String::new()).await;
        let error = api().send_cancel(&cancel(), &to).await.unwrap_err();
        assert_eq!(
            error.error_code(),
            Some(StandardErrorCode::NOT_FOUND_API.code())
        );
    }

    #[tokio::test]
    async fn cancel_ignores_the_success_body() {
        let (to, _server) = serve_once("200 OK", String::new()).await;
        assert_eq!(api().send_cancel(&cancel(), &to).await, Ok(()));
    }

    #[tokio::test]
    async fn closed_port_is_connection_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = HostAndPort::new("127.0.0.1", listener.local_addr().unwrap().port());
        drop(listener);
        assert_eq!(
            api().send_cancel(&cancel(), &to).await,
            Err(ClientApiError::ConnectionRefused)
        );
    }

    #[tokio::test]
    async fn send_commit_attaches_sync_info_header_when_advertiser_wired() {
        use crate::app_info_factory::create_app_info;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
        };
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::platform_utils::platform;

        let ack = PairingCommitAckV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            receipt_mac: vec![4; 32],
        };
        let (to, server) = serve_once("200 OK", serde_json::to_string(&ack).unwrap()).await;
        let (_port_tx, port_rx) = tokio::sync::watch::channel(15432u16);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".into(),
                    network_prefix_length: 24,
                    host_address: "192.168.1.42".into(),
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let factory = Arc::new(SyncInfoFactory::new(
            create_app_info("initiator-app".into()),
            EndpointInfoFactory::new(port_rx, platform().clone()),
        ));
        let advertiser = Arc::new(SyncInfoAdvertiser::new(interfaces, factory));
        let client = api().with_sync_info_advertiser(advertiser);

        assert_eq!(client.send_commit(&commit(), &to).await, Ok(ack));
        let received = server.await.unwrap();
        let encoded = received
            .header(sync_info_header::HEADER)
            .expect("commit must include crosspaste-sync-info header");
        let decoded = sync_info_header::decode(encoded).unwrap();
        assert_eq!(decoded.app_info.app_instance_id, "initiator-app");
        assert_eq!(decoded.endpoint_info.port, 15432);
        assert_eq!(decoded.endpoint_info.host_info_list.len(), 1);
        assert_eq!(
            decoded.endpoint_info.host_info_list[0].host_address,
            "192.168.1.42"
        );
    }

    #[tokio::test]
    async fn send_commit_discovery_off_but_online_falls_back_to_all_interfaces_and_subnet_matches()
    {
        use crate::app_info_factory::create_app_info;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
        };
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::platform_utils::platform;

        let (_port_tx, port_rx) = watch_port(15432);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: false,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![
                    NetworkInterfaceInfo {
                        name: "en0".into(),
                        network_prefix_length: 24,
                        host_address: "192.168.1.11".into(),
                        is_likely_virtual: false,
                        kind: Default::default(),
                    },
                    NetworkInterfaceInfo {
                        name: "en1".into(),
                        network_prefix_length: 24,
                        host_address: "10.0.0.5".into(),
                        is_likely_virtual: false,
                        kind: Default::default(),
                    },
                ]
            }),
        ));
        let factory = Arc::new(SyncInfoFactory::new(
            create_app_info("initiator-app".into()),
            EndpointInfoFactory::new(port_rx, platform().clone()),
        ));
        let advertiser = Arc::new(SyncInfoAdvertiser::new(interfaces, factory));
        let client = api().with_sync_info_advertiser(advertiser);

        // Same subnet as en0 (192.168.1.0/24): only en0 is advertised.
        let encoded_same = client
            .build_commit_advertise_header(&HostAndPort::new("192.168.1.20", 13129))
            .await
            .expect("discovery-off online initiator must still advertise subnet-matched interface");
        let decoded_same = sync_info_header::decode(&encoded_same).unwrap();
        assert_eq!(decoded_same.endpoint_info.host_info_list.len(), 1);
        assert_eq!(
            decoded_same.endpoint_info.host_info_list[0].host_address,
            "192.168.1.11"
        );

        // Cross-subnet peer: falls back to all live interfaces.
        let encoded_cross = client
            .build_commit_advertise_header(&HostAndPort::new("172.16.0.9", 13129))
            .await
            .expect("discovery-off online initiator must fall back to all live interfaces");
        let decoded_cross = sync_info_header::decode(&encoded_cross).unwrap();
        let addrs: Vec<&str> = decoded_cross
            .endpoint_info
            .host_info_list
            .iter()
            .map(|h| h.host_address.as_str())
            .collect();
        assert_eq!(addrs, vec!["192.168.1.11", "10.0.0.5"]);
    }

    #[tokio::test]
    async fn send_commit_truly_offline_omits_sync_info_header() {
        use crate::app_info_factory::create_app_info;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::platform_utils::platform;

        let ack = PairingCommitAckV3 {
            session_id: vec![1; 16],
            transcript_hash: vec![2; 32],
            receipt_mac: vec![4; 32],
        };
        let (to, server) = serve_once("200 OK", serde_json::to_string(&ack).unwrap()).await;
        let (_port_tx, port_rx) = watch_port(15432);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: false,
                network_interfaces: Vec::new(),
            },
            Box::new(Vec::new),
        ));
        let factory = Arc::new(SyncInfoFactory::new(
            create_app_info("initiator-app".into()),
            EndpointInfoFactory::new(port_rx, platform().clone()),
        ));
        let advertiser = Arc::new(SyncInfoAdvertiser::new(interfaces, factory));
        let client = api().with_sync_info_advertiser(advertiser);

        assert_eq!(client.send_commit(&commit(), &to).await, Ok(ack));
        let received = server.await.unwrap();
        assert!(
            received.header(sync_info_header::HEADER).is_none(),
            "truly offline initiator must omit crosspaste-sync-info header"
        );
    }

    fn watch_port(
        port: u16,
    ) -> (
        tokio::sync::watch::Sender<u16>,
        tokio::sync::watch::Receiver<u16>,
    ) {
        tokio::sync::watch::channel(port)
    }
}
