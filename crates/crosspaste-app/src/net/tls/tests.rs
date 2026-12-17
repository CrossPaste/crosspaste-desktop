use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{
    AuthenticatedControlRequest, ControlChallenge, ControlOperation, EndpointInfo, SyncInfo,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::net::ws::{WsAuthChallenge, WsEnvelopeHeader, message_type};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::tls_identity::extract_spki_sha256;
use crosspaste_crypto::{SecureKeyPair, SpkiSha256, TlsIdentity};
use crosspaste_storage::Database;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::{DEFAULT_MIN_TRANSPORT_VERSION, SqlSecureDao};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;

use crate::config::{AppConfig, PasteSyncConfig};
use crate::net::HostAndPort;
use crate::net::paste_client::{
    HEADER_APP_INSTANCE_ID, HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID, PasteClient,
};
use crate::net::routing::paste::PasteRouting;
use crate::net::routing::pull::PullRouting;
use crate::net::server::{PasteServer, server_module};
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VERSION};
use crate::net::ws::WsClientConnector;
use crate::pairing::test_support::{Options, service};
use crate::secure::SecureStore;
use crate::sync::push_session_manager::PushSessionManager;

const SERVER_ID: &str = "server-v4";
const PEER_A_ID: &str = "peer-v4-a";
const PEER_B_ID: &str = "peer-v4-b";
const PEER_V3_ID: &str = "peer-v3-legacy";

/// Test-only client verifier that checks the server certificate matches an expected SPKI SHA-256.
struct TestPinnedServerVerifier {
    expected_spki: SpkiSha256,
    supported_algs: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for TestPinnedServerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestPinnedServerVerifier")
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for TestPinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let spki = extract_spki_sha256(end_entity.as_ref())
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        if spki != self.expected_spki {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::BadSignature,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported_algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

fn tls_client_config(
    server_spki: SpkiSha256,
    client_identity: Option<&TlsIdentity>,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> ClientConfig {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(TestPinnedServerVerifier {
        expected_spki: server_spki,
        supported_algs: provider.signature_verification_algorithms,
    });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut config = match client_identity {
        Some(identity) => builder
            .with_client_auth_cert(
                vec![CertificateDer::from(identity.certificate_der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                    identity.private_key_pkcs8_der().to_vec(),
                )),
            )
            .unwrap(),
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

fn https_reqwest_client(
    server_spki: SpkiSha256,
    client_identity: Option<&TlsIdentity>,
) -> reqwest::Client {
    let tls = tls_client_config(server_spki, client_identity, &[&rustls::version::TLS13]);
    reqwest::Client::builder()
        .no_proxy()
        .tls_backend_preconfigured(tls)
        .build()
        .unwrap()
}

fn plain_reqwest_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

struct DualStackServer {
    server: PasteServer,
    secure_store: Arc<SecureStore>,
    sync_manager: Arc<crate::sync::sync_manager::SyncManager>,
    server_spki: SpkiSha256,
    port: u16,
    addr: SocketAddr,
    _temp_dir: tempfile::TempDir,
}

impl DualStackServer {
    async fn start(peek_timeout: Option<Duration>) -> Self {
        let temp_dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let tls_identity = Arc::new(TlsIdentity::generate());
        let server_spki = *tls_identity.spki_sha256();
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            key_pair,
            tls_identity,
            secure_io,
        ));
        let transport = Arc::new(crate::net::client_api::pairing_v3::PairingV3ClientApi::new(
            Arc::new(PasteClient::new(SERVER_ID.into(), secure_store.clone())),
        ));
        let (pairing_service, _, _) = service(SERVER_ID, Options::default(), transport);
        let sync = crate::net::routing::sync::test_support::fixture_with_pairing(
            SERVER_ID,
            secure_store.clone(),
            true,
            true,
            pairing_service.acceptance_window().clone(),
        );

        let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            sync.routing.app_info.clone(),
            db,
            paths.clone(),
        ));
        let pull = Arc::new(
            PullRouting::new(
                SERVER_ID.into(),
                paste_dao.clone(),
                sync.routing.sync_manager.clone(),
                PasteSyncConfig::default(),
            )
            .with_encrypt_sync(true),
        );
        let paste = Arc::new(PasteRouting::new(
            SERVER_ID.into(),
            sync.routing.sync_manager.clone(),
            paste_dao.clone(),
            8,
            Arc::new(PushSessionManager::new(
                paste_dao,
                paths,
                secure_store.secure_key_pair().clone(),
                &AppConfig::default(),
            )),
        ));
        let ws_connector = WsClientConnector::new(
            sync.routing.app_info.clone(),
            secure_store.clone(),
            Arc::default(),
        );

        // Start SyncManager and register paired peers so pull/paste routes authorize them.
        let sync_manager = sync.routing.sync_manager.clone();
        sync_manager.start();
        for peer_id in [PEER_A_ID, PEER_B_ID, PEER_V3_ID] {
            sync_manager.trust_sync_info(&sample_peer_sync_info(peer_id), None, None);
        }
        for peer_id in [PEER_A_ID, PEER_B_ID, PEER_V3_ID] {
            for _ in 0..50 {
                if sync_manager.get_sync_handler(peer_id).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                sync_manager.get_sync_handler(peer_id).is_some(),
                "SyncHandler for {peer_id} did not register in time"
            );
        }

        let router = server_module(
            pairing_service,
            secure_store.clone(),
            sync.routing,
            pull,
            paste,
            ws_connector,
        );
        let mut server = PasteServer::new(0, router, sync.port)
            .with_tls(secure_store.clone())
            .unwrap();
        if let Some(timeout) = peek_timeout {
            server = server.with_peek_timeout(timeout);
        }
        let port = server.start().await.unwrap();
        Self {
            server,
            secure_store,
            sync_manager,
            server_spki,
            port,
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            _temp_dir: temp_dir,
        }
    }

    async fn stop(&self) {
        self.server.stop().await;
        self.sync_manager.stop();
    }

    fn http_url(&self, path: &str) -> String {
        HostAndPort::new("127.0.0.1", self.port).url(path)
    }

    fn https_url(&self, path: &str) -> String {
        format!("https://127.0.0.1:{}/{path}", self.port)
    }

    fn pair_peer(&self, peer_id: &str, tls_pin: Option<(&TlsIdentity, i32)>) -> SecureKeyPair {
        let peer_keys = SecureKeyPair::generate();
        self.secure_store
            .save_crypt_public_key(peer_id, &peer_keys.crypt_public_key_bytes())
            .unwrap();
        if let Some((identity, min_version)) = tls_pin {
            self.secure_store
                .save_peer_tls_pin(peer_id, identity.spki_sha256(), min_version)
                .unwrap();
        }
        peer_keys
    }
}

fn sample_peer_sync_info(peer_id: &str) -> SyncInfo {
    SyncInfo {
        app_info: AppInfo {
            app_instance_id: peer_id.into(),
            app_version: "3.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "peer".into(),
            pairing_version: Some(3),
            max_transport_version: Some(MAX_TRANSPORT_VERSION),
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{peer_id}"),
            device_name: format!("Device {peer_id}"),
            platform: Platform {
                name: Platform::MACOS.into(),
                arch: "aarch64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            host_info_list: Vec::new(),
            port: 13129,
        },
    }
}

async fn decode_fail(response: reqwest::Response) -> (StatusCode, FailResponse) {
    let status = response.status();
    let body = response.bytes().await.unwrap();
    let fail = serde_json::from_slice(&body).unwrap_or_else(|e| {
        panic!("expected FailResponse JSON for status {status}: {e} ({body:?})")
    });
    (status, fail)
}

#[tokio::test]
async fn concurrent_http_https_ws_and_wss_share_single_port() {
    let srv = DualStackServer::start(None).await;
    let peer_a_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_tls, MAX_TRANSPORT_VERSION)));
    srv.pair_peer(PEER_V3_ID, None);

    let plain = plain_reqwest_client();
    let anon_tls = https_reqwest_client(srv.server_spki, None);
    let peer_a_client = https_reqwest_client(srv.server_spki, Some(&peer_a_tls));

    // 1. Concurrent plaintext HTTP (v3 peer) + anonymous HTTPS discovery + mTLS HTTPS + WS + WSS.
    let http_telnet = async {
        let resp = plain.get(srv.http_url("sync/telnet")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[HEADER_APP_INSTANCE_ID], SERVER_ID);
        assert_eq!(resp.text().await.unwrap(), VERSION.to_string());
    };
    let https_telnet = async {
        let resp = anon_tls
            .get(srv.https_url("sync/telnet"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[HEADER_APP_INSTANCE_ID], SERVER_ID);
        assert_eq!(resp.text().await.unwrap(), VERSION.to_string());
    };
    let http_v3_heartbeat = async {
        let resp = plain
            .get(srv.http_url("sync/heartbeat"))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), VERSION.to_string());
    };
    let mtls_heartbeat_skips_aes = async {
        // Even if a client sends `secure: 1` over TLS, `server_encryption` must pass through
        // without AES-CBC encrypting the response or attaching a `secure` response header.
        let resp = peer_a_client
            .get(srv.https_url("sync/heartbeat"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(HEADER_SECURE).is_none());
        assert_eq!(resp.text().await.unwrap(), VERSION.to_string());
    };
    let mtls_heartbeat_sync_info_without_secure_header = async {
        let resp = peer_a_client
            .post(srv.https_url("sync/heartbeat/syncInfo"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .json(&sample_peer_sync_info(PEER_A_ID))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(HEADER_SECURE).is_none());
        assert_eq!(resp.text().await.unwrap(), VERSION.to_string());
    };
    let mtls_pull_without_secure_header = async {
        // `PullRouting` has `enable_encrypt_sync = true`, yet an authenticated mTLS request
        // satisfies transport confidentiality without `secure: 1`.
        let resp = peer_a_client
            .get(srv.https_url("pull/pasteBatch"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(HEADER_SECURE).is_none());
        assert_eq!(resp.text().await.unwrap(), "[]");
    };
    let mtls_control_without_secure_header = async {
        let challenge: ControlChallenge = peer_a_client
            .get(srv.https_url("sync/control/challenge"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let req = AuthenticatedControlRequest {
            challenge_id: challenge.id,
            challenge_nonce: challenge.nonce,
            target_app_instance_id: SERVER_ID.into(),
            operation: ControlOperation::NotifyExit,
        };
        let resp = peer_a_client
            .post(srv.https_url("sync/control/notifyExit"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .json(&req)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    };
    let plain_ws = async {
        let url = format!(
            "ws://127.0.0.1:{}/ws/sync?appInstanceId={PEER_V3_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
            srv.port
        );
        let (mut ws, resp) = tokio_tungstenite::connect_async(&url).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
        let first = ws.next().await.unwrap().unwrap();
        let TungsteniteMessage::Text(text) = first else {
            panic!("expected auth_challenge header text frame, got {first:?}");
        };
        let header: WsEnvelopeHeader = serde_json::from_str(&text).unwrap();
        assert_eq!(header.kind, message_type::AUTH_CHALLENGE);
    };
    let mtls_wss = async {
        let tcp = TcpStream::connect(srv.addr).await.unwrap();
        let connector = TlsConnector::from(Arc::new(tls_client_config(
            srv.server_spki,
            Some(&peer_a_tls),
            &[&rustls::version::TLS13],
        )));
        let tls_stream = connector
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .unwrap();
        let url = format!(
            "wss://127.0.0.1:{}/ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
            srv.port
        );
        let (mut ws, resp) = tokio_tungstenite::client_async(&url, tls_stream)
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
        let first = ws.next().await.unwrap().unwrap();
        let TungsteniteMessage::Text(text) = first else {
            panic!("expected auth_challenge header text frame, got {first:?}");
        };
        let header: WsEnvelopeHeader = serde_json::from_str(&text).unwrap();
        assert_eq!(header.kind, message_type::AUTH_CHALLENGE);
        let second = ws.next().await.unwrap().unwrap();
        let TungsteniteMessage::Binary(payload) = second else {
            panic!("expected auth_challenge payload binary frame");
        };
        let challenge: WsAuthChallenge = serde_json::from_slice(&payload).unwrap();
        assert!(!challenge.nonce.is_empty());
    };

    tokio::join!(
        http_telnet,
        https_telnet,
        http_v3_heartbeat,
        mtls_heartbeat_skips_aes,
        mtls_heartbeat_sync_info_without_secure_header,
        mtls_pull_without_secure_header,
        mtls_control_without_secure_header,
        plain_ws,
        mtls_wss,
    );

    srv.stop().await;
}

#[tokio::test]
async fn anti_downgrade_ratchet_rejects_plaintext_with_426_across_http_and_ws() {
    let srv = DualStackServer::start(None).await;
    let peer_a_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_tls, MAX_TRANSPORT_VERSION)));
    let plain = plain_reqwest_client();

    for path in ["sync/heartbeat", "pull/paste", "sync/notifyExit"] {
        let resp = plain
            .get(srv.http_url(path))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.headers()[axum::http::header::UPGRADE], "TLS/1.3");
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED, "path={path}");
        assert_eq!(
            fail.error_code,
            StandardErrorCode::UNTRUSTED_IDENTITY.code(),
            "path={path}"
        );
    }

    // Bootstrap endpoints are TLS-only even for unauthenticated plaintext callers.
    let resp = plain
        .get(srv.http_url("sync/tls/bootstrap/challenge"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);

    // Plaintext WS upgrade for a ratcheted peer must be rejected with HTTP 426 before 101.
    let ws_url = format!(
        "ws://127.0.0.1:{}/ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
        srv.port
    );
    let err = tokio_tungstenite::connect_async(&ws_url).await.unwrap_err();
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        }
        other => panic!("expected HTTP 426 response, got {other:?}"),
    }

    // Public discovery routes remain reachable over plaintext during Phase 1.
    let telnet = plain
        .get(srv.http_url("sync/telnet"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .send()
        .await
        .unwrap();
    assert_eq!(telnet.status(), StatusCode::OK);

    srv.stop().await;
}

#[tokio::test]
async fn tls_rejects_impersonation_anonymous_protected_and_legacy_notices() {
    let srv = DualStackServer::start(None).await;
    let peer_a_tls = TlsIdentity::generate();
    let peer_b_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_tls, MAX_TRANSPORT_VERSION)));
    srv.pair_peer(PEER_B_ID, Some((&peer_b_tls, MAX_TRANSPORT_VERSION)));

    let peer_a_client = https_reqwest_client(srv.server_spki, Some(&peer_a_tls));
    let anon_client = https_reqwest_client(srv.server_spki, None);

    // Peer A presenting its own mTLS certificate cannot claim Peer B's appInstanceId.
    let resp = peer_a_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, PEER_B_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (status, fail) = decode_fail(resp).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        fail.error_code,
        StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code()
    );

    // Lateral impersonation on WSS is rejected before WebSocket upgrade.
    let tcp = TcpStream::connect(srv.addr).await.unwrap();
    let connector = TlsConnector::from(Arc::new(tls_client_config(
        srv.server_spki,
        Some(&peer_a_tls),
        &[&rustls::version::TLS13],
    )));
    let tls_stream = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let impersonated_ws = format!(
        "wss://127.0.0.1:{}/ws/sync?appInstanceId={PEER_B_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
        srv.port
    );
    let err = tokio_tungstenite::client_async(&impersonated_ws, tls_stream)
        .await
        .unwrap_err();
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        }
        other => panic!("expected HTTP 400 rejection before WS upgrade, got {other:?}"),
    }

    // Anonymous TLS on protected routes returns 401 UNTRUSTED_IDENTITY.
    let resp = anon_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (status, fail) = decode_fail(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    // Legacy unauthenticated notices are rejected over TLS even for authenticated peers.
    let resp = peer_a_client
        .get(srv.https_url("sync/notifyExit"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .send()
        .await
        .unwrap();
    let (_status, fail) = decode_fail(resp).await;
    assert_eq!(fail.error_code, StandardErrorCode::NOT_FOUND_API.code());

    // Conflicting duplicate appInstanceId headers are rejected as INVALID_PARAMETER.
    let resp = peer_a_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .header(HEADER_APP_INSTANCE_ID, PEER_B_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (_status, fail) = decode_fail(resp).await;
    assert_eq!(fail.error_code, StandardErrorCode::INVALID_PARAMETER.code());

    srv.stop().await;
}

#[tokio::test]
async fn legacy_paired_peer_over_tls_gets_bootstrap_required_but_ratcheted_peer_with_wrong_cert_gets_401()
 {
    let srv = DualStackServer::start(None).await;
    // Peer V3 has a legacy CryptPublicKey with min_transport_version = 3 and no pinned TLS cert.
    srv.pair_peer(PEER_V3_ID, None);
    assert_eq!(
        srv.secure_store
            .peer_min_transport_version(PEER_V3_ID)
            .unwrap(),
        DEFAULT_MIN_TRANSPORT_VERSION
    );

    // Peer A is already pinned and ratcheted to v4.
    let peer_a_pinned_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_pinned_tls, MAX_TRANSPORT_VERSION)));

    let unpinned_cert = TlsIdentity::generate();
    let unpinned_client = https_reqwest_client(srv.server_spki, Some(&unpinned_cert));

    // 1. Existing v3 paired peer presenting a client cert receives 428 TLS_BOOTSTRAP_REQUIRED
    //    (never DECRYPT_FAIL, so it safely triggers bootstrap without discarding keys).
    let resp = unpinned_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (status, fail) = decode_fail(resp).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(
        fail.error_code,
        StandardErrorCode::TLS_BOOTSTRAP_REQUIRED.code()
    );

    // 2. An already-ratcheted v4 peer presenting a DIFFERENT (unpinned) certificate must receive
    //    401 UNTRUSTED_IDENTITY, never TLS_BOOTSTRAP_REQUIRED.
    let resp = unpinned_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (status, fail) = decode_fail(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    // 3. Unknown peer presenting a self-signed cert receives 401 UNTRUSTED_IDENTITY.
    let resp = unpinned_client
        .get(srv.https_url("sync/heartbeat"))
        .header(HEADER_APP_INSTANCE_ID, "unknown-device")
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let (status, fail) = decode_fail(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    srv.stop().await;
}

#[tokio::test]
async fn keep_alive_mtls_connection_enforces_unpair_immediately() {
    let srv = DualStackServer::start(None).await;
    let peer_a_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_tls, MAX_TRANSPORT_VERSION)));

    let tcp = TcpStream::connect(srv.addr).await.unwrap();
    let connector = TlsConnector::from(Arc::new(tls_client_config(
        srv.server_spki,
        Some(&peer_a_tls),
        &[&rustls::version::TLS13],
    )));
    let tls_stream = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls_stream))
        .await
        .unwrap();
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let make_req = || {
        http::Request::builder()
            .method("GET")
            .uri("/sync/heartbeat")
            .header("host", format!("127.0.0.1:{}", srv.port))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .body(Full::new(Bytes::new()))
            .unwrap()
    };

    // First request on the keep-alive mTLS connection succeeds.
    let first = sender.send_request(make_req()).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let _ = first.into_body().collect().await.unwrap();

    // Unpair Peer A while the TLS keep-alive connection stays open.
    srv.secure_store.delete_crypt_public_key(PEER_A_ID).unwrap();

    // Next request on the SAME keep-alive connection must immediately be rejected with 401.
    let second = sender.send_request(make_req()).await.unwrap();
    assert_eq!(second.status(), StatusCode::UNAUTHORIZED);
    let body = second.into_body().collect().await.unwrap().to_bytes();
    let fail: FailResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    drop(sender);
    let _ = conn_task.await;
    srv.stop().await;
}

#[tokio::test]
async fn tls12_clients_are_rejected_by_tls13_only_server() {
    let srv = DualStackServer::start(None).await;
    let tcp = TcpStream::connect(srv.addr).await.unwrap();
    let tls12_config = Arc::new(tls_client_config(
        srv.server_spki,
        None,
        &[&rustls::version::TLS12],
    ));
    let connector = TlsConnector::from(tls12_config);
    let result = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await;
    assert!(result.is_err(), "TLS 1.2 handshake must be rejected");
    srv.stop().await;
}

#[tokio::test]
async fn slowloris_peek_timeout_closes_idle_and_fragmented_connections_without_blocking_peers() {
    let srv = DualStackServer::start(Some(Duration::from_millis(80))).await;

    // Connection 1: opens TCP and sends nothing.
    let mut idle_stream = TcpStream::connect(srv.addr).await.unwrap();
    // Connection 2: sends only the first byte of a TLS handshake record (0x16) and stalls.
    let mut partial_stream = TcpStream::connect(srv.addr).await.unwrap();
    partial_stream.write_all(&[0x16]).await.unwrap();

    // A normal HTTPS request on the same port must succeed immediately while slow connections wait.
    let anon_client = https_reqwest_client(srv.server_spki, None);
    let resp = anon_client
        .get(srv.https_url("sync/telnet"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Both stalled connections must be closed promptly after peek timeout.
    let mut buf1 = [0u8; 8];
    let n1 = tokio::time::timeout(Duration::from_secs(2), idle_stream.read(&mut buf1))
        .await
        .expect("idle connection should close after peek timeout")
        .unwrap();
    assert_eq!(n1, 0, "idle connection must receive EOF");

    let mut buf2 = [0u8; 8];
    let res2 = tokio::time::timeout(Duration::from_secs(2), partial_stream.read(&mut buf2))
        .await
        .expect("fragmented TLS peek should close after peek timeout");
    let closed = match &res2 {
        Ok(0) => true,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
        _ => false,
    };
    assert!(
        closed,
        "fragmented connection must be closed (EOF or RST), got {res2:?}"
    );

    srv.stop().await;
}

#[tokio::test]
async fn tls_response_flush_handle_fires_after_tls_record_flushes() {
    use axum::Router;
    use axum::extract::Request;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::watch;

    use crate::net::server::ResponseFlushHandle;

    let secure_store = Arc::new(SecureStore::in_memory());
    let server_spki = *secure_store.tls_identity().spki_sha256();
    let flushed = Arc::new(AtomicBool::new(false));
    let flushed_clone = flushed.clone();

    let router = Router::new().route(
        "/flush-probe",
        get(move |req: Request| {
            let flushed = flushed_clone.clone();
            async move {
                let handle = req
                    .extensions()
                    .get::<ResponseFlushHandle>()
                    .cloned()
                    .expect("PasteServer must attach ResponseFlushHandle on TLS requests");
                let rx = handle.wait_for_response_flush();
                tokio::spawn(async move {
                    if rx.await.is_ok() {
                        flushed.store(true, Ordering::Release);
                    }
                });
                (StatusCode::OK, "ok").into_response()
            }
        }),
    );

    let (port_tx, _port_rx) = watch::channel(0u16);
    let server = PasteServer::new(0, router, port_tx)
        .with_tls(secure_store)
        .unwrap();
    let port = server.start().await.unwrap();

    let client = https_reqwest_client(server_spki, None);
    let resp = client
        .get(format!("https://127.0.0.1:{port}/flush-probe"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "ok");

    for _ in 0..50 {
        if flushed.load(Ordering::Acquire) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        flushed.load(Ordering::Acquire),
        "ResponseFlushHandle must notify after TLS ciphertext is flushed to the TCP socket"
    );

    server.stop().await;
}

#[tokio::test]
async fn stalled_request_body_times_out_and_releases_connection_permit() {
    use tokio::sync::watch;

    let temp_dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::open_in_memory().unwrap());
    let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
    let secure_store = Arc::new(SecureStore::with_tls_identity(
        Arc::new(SecureKeyPair::generate()),
        Arc::new(TlsIdentity::generate()),
        secure_io,
    ));
    let server_spki = *secure_store.tls_identity().spki_sha256();
    let transport = Arc::new(crate::net::client_api::pairing_v3::PairingV3ClientApi::new(
        Arc::new(PasteClient::new(SERVER_ID.into(), secure_store.clone())),
    ));
    let (pairing_service, _, _) = service(SERVER_ID, Options::default(), transport);
    let sync = crate::net::routing::sync::test_support::fixture_with_pairing(
        SERVER_ID,
        secure_store.clone(),
        true,
        true,
        pairing_service.acceptance_window().clone(),
    );
    let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
    let paste_dao = Arc::new(SqlPasteDao::new(
        sync.routing.app_info.clone(),
        db,
        paths.clone(),
    ));
    let pull = Arc::new(PullRouting::new(
        SERVER_ID.into(),
        paste_dao.clone(),
        sync.routing.sync_manager.clone(),
        PasteSyncConfig::default(),
    ));
    let paste = Arc::new(PasteRouting::new(
        SERVER_ID.into(),
        sync.routing.sync_manager.clone(),
        paste_dao.clone(),
        8,
        Arc::new(PushSessionManager::new(
            paste_dao,
            paths,
            secure_store.secure_key_pair().clone(),
            &AppConfig::default(),
        )),
    ));
    let ws_connector = WsClientConnector::new(
        sync.routing.app_info.clone(),
        secure_store.clone(),
        Arc::default(),
    );
    let router = server_module(
        pairing_service,
        secure_store.clone(),
        sync.routing,
        pull,
        paste,
        ws_connector,
    );

    let (port_tx, _port_rx) = watch::channel(0u16);
    let server = PasteServer::new(0, router, port_tx)
        .with_tls(secure_store)
        .unwrap()
        .with_max_connections(1)
        .with_body_idle_timeout(Duration::from_millis(80));
    let port = server.start().await.unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));

    // Send complete HTTP headers for a public pairing route with Content-Length: 100, then stall
    // without transmitting the body.
    let mut stalled = TcpStream::connect(addr).await.unwrap();
    stalled
        .write_all(
            b"POST /sync/pairing/v3/intent HTTP/1.1\r\n\
              Host: 127.0.0.1\r\n\
              appInstanceId: stalled-peer\r\n\
              Content-Type: application/json\r\n\
              Content-Length: 100\r\n\r\n",
        )
        .await
        .unwrap();

    // Wait briefly so the server accepts and begins waiting on the stalled body.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // With max_connections = 1 occupied by the stalled connection, a second connection is dropped.
    let mut blocked = TcpStream::connect(addr).await.unwrap();
    let mut probe_buf = [0u8; 8];
    let blocked_res =
        tokio::time::timeout(Duration::from_millis(40), blocked.read(&mut probe_buf)).await;
    assert!(
        matches!(blocked_res, Ok(Ok(0)) | Ok(Err(_))),
        "second connection must be rejected while single permit is held, got {blocked_res:?}"
    );

    // Drain the stalled socket until the server closes it after body_idle_timeout.
    let mut drain = Vec::new();
    let drained = tokio::time::timeout(Duration::from_secs(2), stalled.read_to_end(&mut drain))
        .await
        .expect("stalled body connection must close after idle timeout");
    let closed_cleanly = match &drained {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
        Err(_) => false,
    };
    assert!(
        closed_cleanly,
        "unexpected error waiting for stalled socket closure: {drained:?}"
    );
    drop(stalled);

    // Once the stalled connection closes, the permit is released and normal requests succeed.
    let anon_client = https_reqwest_client(server_spki, None);
    let mut recovered = false;
    for _ in 0..30 {
        if let Ok(resp) = anon_client
            .get(format!("https://127.0.0.1:{port}/sync/telnet"))
            .send()
            .await
            && resp.status() == StatusCode::OK
        {
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        recovered,
        "connection permit must be reclaimed after stalled request body times out"
    );

    server.stop().await;
}

#[tokio::test]
async fn streaming_request_body_resets_idle_timeout_on_progress() {
    use axum::Router;
    use axum::body::Bytes;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use tokio::sync::watch;

    let router = Router::new().route(
        "/upload",
        post(|body: Bytes| async move { (StatusCode::OK, body.len().to_string()).into_response() }),
    );
    let (port_tx, _port_rx) = watch::channel(0u16);
    let server =
        PasteServer::new(0, router, port_tx).with_body_idle_timeout(Duration::from_millis(80));
    let port = server.start().await.unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));

    let mut stream = TcpStream::connect(addr).await.unwrap();
    let chunks = [
        b"chunk-01",
        b"chunk-02",
        b"chunk-03",
        b"chunk-04",
        b"chunk-05",
    ];
    let total_len: usize = chunks.iter().map(|c| c.len()).sum();
    let headers = format!(
        "POST /upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {total_len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(headers.as_bytes()).await.unwrap();

    // Send 5 chunks spaced 30ms apart (total 150ms > 80ms idle timeout, each gap < 80ms).
    for chunk in chunks {
        tokio::time::sleep(Duration::from_millis(30)).await;
        stream.write_all(chunk).await.unwrap();
    }

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut response))
        .await
        .expect("streaming upload response timed out")
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(
        text.starts_with("HTTP/1.1 200 OK") && text.ends_with(&total_len.to_string()),
        "active streaming body should not trigger idle timeout, got: {text:?}"
    );

    server.stop().await;
}

#[tokio::test]
async fn upgraded_websocket_holds_connection_permit_until_closed() {
    use tokio::sync::watch;

    let temp_dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::open_in_memory().unwrap());
    let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
    let secure_store = Arc::new(SecureStore::with_tls_identity(
        Arc::new(SecureKeyPair::generate()),
        Arc::new(TlsIdentity::generate()),
        secure_io,
    ));
    let server_spki = *secure_store.tls_identity().spki_sha256();
    let peer_a_keys = SecureKeyPair::generate();
    let peer_a_tls = TlsIdentity::generate();
    secure_store
        .save_crypt_public_key(PEER_A_ID, &peer_a_keys.crypt_public_key_bytes())
        .unwrap();
    secure_store
        .save_peer_tls_pin(PEER_A_ID, peer_a_tls.spki_sha256(), MAX_TRANSPORT_VERSION)
        .unwrap();

    let transport = Arc::new(crate::net::client_api::pairing_v3::PairingV3ClientApi::new(
        Arc::new(PasteClient::new(SERVER_ID.into(), secure_store.clone())),
    ));
    let (pairing_service, _, _) = service(SERVER_ID, Options::default(), transport);
    let sync = crate::net::routing::sync::test_support::fixture_with_pairing(
        SERVER_ID,
        secure_store.clone(),
        true,
        true,
        pairing_service.acceptance_window().clone(),
    );
    let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
    let paste_dao = Arc::new(SqlPasteDao::new(
        sync.routing.app_info.clone(),
        db,
        paths.clone(),
    ));
    let pull = Arc::new(PullRouting::new(
        SERVER_ID.into(),
        paste_dao.clone(),
        sync.routing.sync_manager.clone(),
        PasteSyncConfig::default(),
    ));
    let paste = Arc::new(PasteRouting::new(
        SERVER_ID.into(),
        sync.routing.sync_manager.clone(),
        paste_dao.clone(),
        8,
        Arc::new(PushSessionManager::new(
            paste_dao,
            paths,
            secure_store.secure_key_pair().clone(),
            &AppConfig::default(),
        )),
    ));
    let ws_connector = WsClientConnector::new(
        sync.routing.app_info.clone(),
        secure_store.clone(),
        Arc::default(),
    );
    let router = server_module(
        pairing_service,
        secure_store.clone(),
        sync.routing,
        pull,
        paste,
        ws_connector,
    );

    let (port_tx, _port_rx) = watch::channel(0u16);
    let server = PasteServer::new(0, router, port_tx)
        .with_tls(secure_store)
        .unwrap()
        .with_max_connections(1);
    let port = server.start().await.unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));

    // Upgrade to WSS and receive the first auth_challenge frame so Hyper's HTTP/1 connection has
    // already finished and handed the underlying TLS/TrackedIo socket to the WS task.
    let tcp = TcpStream::connect(addr).await.unwrap();
    let connector = TlsConnector::from(Arc::new(tls_client_config(
        server_spki,
        Some(&peer_a_tls),
        &[&rustls::version::TLS13],
    )));
    let tls_stream = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let ws_url = format!(
        "wss://127.0.0.1:{port}/ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1"
    );
    let (mut ws, resp) = tokio_tungstenite::client_async(&ws_url, tls_stream)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
    let first = ws.next().await.unwrap().unwrap();
    assert!(matches!(first, TungsteniteMessage::Text(_)));

    // While the upgraded WSS socket remains open, the single permit must still be occupied.
    let mut blocked = TcpStream::connect(addr).await.unwrap();
    let mut buf = [0u8; 8];
    let blocked_res = tokio::time::timeout(Duration::from_millis(200), blocked.read(&mut buf))
        .await
        .expect("server must immediately drop excess connection while WS holds the only permit");
    assert!(
        matches!(blocked_res, Ok(0) | Err(_)),
        "expected closed/reset socket while WS holds permit, got {blocked_res:?}"
    );

    // Close the upgraded WSS connection; the permit must be released promptly.
    drop(ws);
    let anon_client = https_reqwest_client(server_spki, None);
    let mut recovered = false;
    for _ in 0..50 {
        if let Ok(resp) = anon_client
            .get(format!("https://127.0.0.1:{port}/sync/telnet"))
            .send()
            .await
            && resp.status() == StatusCode::OK
        {
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        recovered,
        "connection permit must be released once the upgraded WebSocket closes"
    );

    server.stop().await;
}
