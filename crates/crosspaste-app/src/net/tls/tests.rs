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
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VERSION};
use crate::net::ws::WsClientConnector;
use crate::pairing::test_support::{Options, service};
use crate::routing::paste::PasteRouting;
use crate::routing::pull::PullRouting;
use crate::secure::SecureStore;
use crate::server::{PasteServer, server_module};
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
    config_manager: Arc<crate::config::ConfigManager>,
    sync_manager: Arc<crate::sync::sync_manager::SyncManager>,
    paste_dao: Arc<SqlPasteDao>,
    paths: Arc<UserDataPathProvider>,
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
        let sync = crate::routing::sync::test_support::fixture_with_pairing_and_db(
            SERVER_ID,
            secure_store.clone(),
            db.clone(),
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
        let mut app_config = AppConfig::default();
        app_config.sync.enable_encrypt_sync = true;
        let config_manager = Arc::new(crate::config::ConfigManager::for_user_dir(
            temp_dir.path(),
            app_config.clone(),
        ));
        let pull = Arc::new(
            PullRouting::new(
                SERVER_ID.into(),
                paste_dao.clone(),
                sync.routing.sync_manager.clone(),
                PasteSyncConfig::default(),
            )
            .with_config_manager(config_manager.clone()),
        );
        let paste = Arc::new(
            PasteRouting::new(
                SERVER_ID.into(),
                sync.routing.sync_manager.clone(),
                paste_dao.clone(),
                8,
                Arc::new(PushSessionManager::new(
                    paste_dao.clone(),
                    paths.clone(),
                    secure_store.secure_key_pair().clone(),
                    &app_config,
                )),
            )
            .with_config_manager(config_manager.clone()),
        );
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
            config_manager,
            sync_manager,
            paste_dao,
            paths,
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

    use crate::server::ResponseFlushHandle;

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
    let sync = crate::routing::sync::test_support::fixture_with_pairing(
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
    let sync = crate::routing::sync::test_support::fixture_with_pairing(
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

/// Exhaustive table-driven security policy test covering every single `ProtectedPaired` route
/// classified by `net::tls::classify_route` (both exact paths and path prefixes) under
/// `enable_encrypt_sync = true`:
/// 1. Completeness: the table covers 100% of `PROTECTED_PAIRED_EXACT_PATHS` and
///    `PROTECTED_PAIRED_PREFIXES`.
/// 2. Ratcheted v4 peer over plaintext -> `426 Upgrade Required` (`UNTRUSTED_IDENTITY`).
/// 3. Anonymous TLS (no client cert) -> `401 Unauthorized` (`UNTRUSTED_IDENTITY`).
/// 4. Impersonating mTLS (`PEER_A_ID` cert claiming `PEER_B_ID`) -> `400 NOT_MATCH_APP_INSTANCE_ID`.
/// 5. Legacy v3 peer over plaintext WITHOUT `secure: 1` -> `400 DECRYPT_FAIL` on all data-plane
///    and authenticated control routes, ignored on `heartbeat/syncInfo`, rejected on unauthenticated
///    `/ws/sync`, and allowed on liveness/challenge/proof routes.
/// 6. Legacy v3 peer over plaintext WITH `secure: 1` (valid ECDH ciphertext) -> accepted (`200`).
/// 7. Authenticated v4 mTLS peer over HTTPS WITHOUT `secure: 1` -> accepted (`200`, no AES header).
#[tokio::test]
async fn protected_paired_routes_security_policy_table() {
    use std::collections::BTreeSet;

    use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX, PullFileRequest};
    use crosspaste_core::dto::push::{
        FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH,
        PushCompleteResponse, PushPrepareResponse, headers as push_headers,
    };
    use crosspaste_core::paste::{
        FileInfoTree, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_storage::paste::SourceIcon;

    use crate::net::sync_api::ENDPOINT_PROOF_PREFIX;
    use crate::net::tls::{
        PROTECTED_PAIRED_EXACT_PATHS, PROTECTED_PAIRED_PREFIXES, RoutePolicy, classify_route,
    };

    #[derive(Clone, Copy)]
    enum Method {
        Get,
        Post,
        Ws,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum V3PlaintextPolicy {
        /// Must be rejected with `400 DECRYPT_FAIL` when `enable_encrypt_sync = true`.
        RejectDecryptFail,
        /// `POST /sync/heartbeat/syncInfo`: acknowledged with version without mutating peer state.
        IgnoreSyncInfoMutation,
        /// Non-confidential liveness/proof/challenge routes allowed over legacy v3 plaintext.
        AllowPlaintext,
        /// WebSocket without `authVersion=1` is rejected before upgrade.
        RejectUnauthenticatedWs,
    }

    struct RouteCase {
        name: &'static str,
        /// Exact path or prefix key matching `PROTECTED_PAIRED_*` for completeness verification.
        policy_key: &'static str,
        method: Method,
        /// Concrete request path (without leading `/`) including query/path params.
        request_path: String,
        v3_plaintext: V3PlaintextPolicy,
        /// Extra headers required on the request (e.g. `X-Sync-Mode: push`).
        extra_headers: Vec<(&'static str, String)>,
        /// Plaintext request body bytes (for POST routes).
        body: Vec<u8>,
        /// Content-Type for unencrypted / mTLS POST requests.
        content_type: &'static str,
        /// Whether v3 `secure: 1` sends an empty 0-byte body (Kotlin `completePush` compat).
        v3_secure_empty_body: bool,
        /// Whether this route should be tested in the positive pass last (e.g., `notifyRemove`).
        destructive: bool,
    }

    let srv = DualStackServer::start(None).await;
    let peer_a_tls = TlsIdentity::generate();
    let peer_b_tls = TlsIdentity::generate();
    srv.pair_peer(PEER_A_ID, Some((&peer_a_tls, MAX_TRANSPORT_VERSION)));
    srv.pair_peer(PEER_B_ID, Some((&peer_b_tls, MAX_TRANSPORT_VERSION)));
    let peer_v3_keys = srv.pair_peer(PEER_V3_ID, None);

    // Build peer_v3's client-side SecureMessageProcessor for encrypting v3 `secure: 1` requests.
    let v3_client_store = SecureStore::new(
        Arc::new(peer_v3_keys),
        Arc::new(SqlSecureDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        ))),
    );
    v3_client_store
        .save_crypt_public_key(
            SERVER_ID,
            &srv.secure_store.secure_key_pair().crypt_public_key_bytes(),
        )
        .unwrap();
    let v3_processor = v3_client_store.get_message_processor(SERVER_ID).unwrap();

    // Seed local text paste, local file paste, and local source icon for positive pull tests.
    let text_paste = PasteData {
        app_instance_id: SERVER_ID.into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            "seeded-local-text".into(),
            None,
        ))),
        ..PasteData::default()
    };
    srv.paste_dao
        .create_paste_data(&text_paste, Some(paste_state::LOADED))
        .unwrap();

    let file_payload = b"seeded-local-file-chunk".to_vec();
    let file_dir = srv._temp_dir.path().join("seeded-file");
    std::fs::create_dir_all(&file_dir).unwrap();
    std::fs::write(file_dir.join("seed.bin"), &file_payload).unwrap();
    let file_item = create::files(
        Vec::new(),
        Some(file_dir.to_str().unwrap().into()),
        vec!["seed.bin".into()],
        [(
            "seed.bin".into(),
            FileInfoTree::File {
                size: file_payload.len() as i64,
                hash: "seed.bin".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let seeded_file_id = srv
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: SERVER_ID.into(),
                paste_type: PasteType::FILE.code,
                size: file_item.size,
                hash: file_item.hash.clone(),
                paste_appear_item: Some(PasteItem::Files(file_item)),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    SourceIcon::new(&srv.paths, SERVER_ID, "SeedApp")
        .unwrap()
        .store(b"seeded-icon-bytes")
        .unwrap();

    let plain = plain_reqwest_client();
    let anon_tls = https_reqwest_client(srv.server_spki, None);
    let peer_a_tls_client = https_reqwest_client(srv.server_spki, Some(&peer_a_tls));

    let make_push_file_paste = |remote_id: i64, sender_id: &str| -> PasteData {
        let item = create::files(
            Vec::new(),
            Some("/tmp".into()),
            vec!["upload.bin".into()],
            [(
                "upload.bin".into(),
                FileInfoTree::File {
                    size: 5,
                    hash: format!("upload-{remote_id}"),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        PasteData {
            id: remote_id,
            app_instance_id: sender_id.into(),
            paste_type: PasteType::FILE.code,
            size: item.size,
            hash: item.hash.clone(),
            paste_appear_item: Some(PasteItem::Files(item)),
            ..PasteData::default()
        }
    };

    // Pre-create one real push session for PEER_V3_ID so the negative security pass for
    // /sync/file/push and /sync/paste/push/complete runs against a real live session token
    // (proving unencrypted requests are rejected with DECRYPT_FAIL even with valid credentials).
    let neg_v3_session: PushPrepareResponse = {
        let body = serde_json::to_vec(&make_push_file_paste(501, PEER_V3_ID)).unwrap();
        let resp = plain
            .post(srv.http_url("sync/paste"))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .header(push_headers::SYNC_MODE, push_headers::SYNC_MODE_PUSH)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(v3_processor.encrypt(&body))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let decrypted = v3_processor.decrypt(&resp.bytes().await.unwrap()).unwrap();
        serde_json::from_slice(&decrypted).unwrap()
    };

    let nonce = uuid::Uuid::new_v4().to_string();
    let live_paste_json = serde_json::to_vec(&PasteData {
        id: 601,
        app_instance_id: PEER_V3_ID.into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            "live-table-paste".into(),
            None,
        ))),
        ..PasteData::default()
    })
    .unwrap();
    let push_prepare_json = serde_json::to_vec(&make_push_file_paste(602, PEER_V3_ID)).unwrap();
    let file_pull_json = serde_json::to_vec(&PullFileRequest {
        id: seeded_file_id,
        chunk_index: 0,
    })
    .unwrap();
    let mut forged_v3_sync_info = sample_peer_sync_info(PEER_V3_ID);
    forged_v3_sync_info.endpoint_info.port = 55555;
    let sync_info_json = serde_json::to_vec(&forged_v3_sync_info).unwrap();

    let table: Vec<RouteCase> = vec![
        RouteCase {
            name: "GET /sync/heartbeat",
            policy_key: "/sync/heartbeat",
            method: Method::Get,
            request_path: "sync/heartbeat".into(),
            v3_plaintext: V3PlaintextPolicy::AllowPlaintext,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /sync/heartbeat/proof/{nonce}",
            policy_key: ENDPOINT_PROOF_PREFIX,
            method: Method::Get,
            request_path: format!("{}{nonce}", ENDPOINT_PROOF_PREFIX.trim_start_matches('/')),
            v3_plaintext: V3PlaintextPolicy::AllowPlaintext,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/heartbeat/syncInfo",
            policy_key: "/sync/heartbeat/syncInfo",
            method: Method::Post,
            request_path: "sync/heartbeat/syncInfo".into(),
            v3_plaintext: V3PlaintextPolicy::IgnoreSyncInfoMutation,
            extra_headers: vec![],
            body: sync_info_json,
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /sync/control/challenge",
            policy_key: "/sync/control/challenge",
            method: Method::Get,
            request_path: "sync/control/challenge".into(),
            v3_plaintext: V3PlaintextPolicy::AllowPlaintext,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/control/notifyExit",
            policy_key: "/sync/control/notifyExit",
            method: Method::Post,
            request_path: "sync/control/notifyExit".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: b"{}".to_vec(),
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/control/notifyRemove",
            policy_key: "/sync/control/notifyRemove",
            method: Method::Post,
            request_path: "sync/control/notifyRemove".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: b"{}".to_vec(),
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: true,
        },
        RouteCase {
            name: "GET /pull/paste",
            policy_key: "/pull/paste",
            method: Method::Get,
            request_path: "pull/paste".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /pull/pasteBatch",
            policy_key: "/pull/pasteBatch",
            method: Method::Get,
            request_path: "pull/pasteBatch".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /pull/pasteBatchById",
            policy_key: "/pull/pasteBatchById",
            method: Method::Get,
            request_path: "pull/pasteBatchById?afterId=0&limit=10".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /pull/file",
            policy_key: FILE_PULL_PATH,
            method: Method::Post,
            request_path: "pull/file".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: file_pull_json,
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /pull/icon/{source}",
            policy_key: ICON_PULL_PREFIX,
            method: Method::Get,
            request_path: "pull/icon/SeedApp".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/paste (live)",
            policy_key: PUSH_PREPARE_PATH,
            method: Method::Post,
            request_path: "sync/paste".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: live_paste_json,
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/paste (push prepare)",
            policy_key: PUSH_PREPARE_PATH,
            method: Method::Post,
            request_path: "sync/paste".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![(push_headers::SYNC_MODE, push_headers::SYNC_MODE_PUSH.into())],
            body: push_prepare_json,
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/file/push",
            policy_key: FILE_PUSH_PATH,
            method: Method::Post,
            request_path: "sync/file/push".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![
                (push_headers::PASTE_ID, neg_v3_session.paste_id.to_string()),
                (
                    push_headers::SESSION_TOKEN,
                    neg_v3_session.session_token.clone(),
                ),
                (push_headers::CHUNK_INDEX, "0".into()),
            ],
            body: b"hello".to_vec(),
            content_type: "application/octet-stream",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/paste/push/complete",
            policy_key: PUSH_COMPLETE_PATH,
            method: Method::Post,
            request_path: "sync/paste/push/complete".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![
                (push_headers::PASTE_ID, neg_v3_session.paste_id.to_string()),
                (
                    push_headers::SESSION_TOKEN,
                    neg_v3_session.session_token.clone(),
                ),
            ],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: true,
            destructive: false,
        },
        RouteCase {
            name: "POST /sync/icon/push/{source}",
            policy_key: ICON_PUSH_PREFIX,
            method: Method::Post,
            request_path: "sync/icon/push/TableIcon".into(),
            v3_plaintext: V3PlaintextPolicy::RejectDecryptFail,
            extra_headers: vec![],
            body: b"table-icon-bytes".to_vec(),
            content_type: "application/octet-stream",
            v3_secure_empty_body: false,
            destructive: false,
        },
        RouteCase {
            name: "GET /ws/sync",
            policy_key: "/ws/sync",
            method: Method::Ws,
            request_path: "ws/sync".into(),
            v3_plaintext: V3PlaintextPolicy::RejectUnauthenticatedWs,
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
            v3_secure_empty_body: false,
            destructive: false,
        },
    ];

    // 1. Completeness: every ProtectedPaired exact path and prefix must be in the table.
    let expected_keys: BTreeSet<&str> = PROTECTED_PAIRED_EXACT_PATHS
        .iter()
        .chain(PROTECTED_PAIRED_PREFIXES.iter())
        .copied()
        .collect();
    let covered_keys: BTreeSet<&str> = table.iter().map(|c| c.policy_key).collect();
    assert_eq!(
        covered_keys, expected_keys,
        "ProtectedPaired policy table drifted from net::tls::classify_route"
    );
    for case in &table {
        let bare_path = format!(
            "/{}",
            case.request_path
                .split('?')
                .next()
                .unwrap_or(&case.request_path)
        );
        assert_eq!(
            classify_route(&bare_path),
            RoutePolicy::ProtectedPaired,
            "case {} must classify as ProtectedPaired",
            case.name
        );
    }

    let build_http = |client: &reqwest::Client,
                      url: String,
                      method: Method,
                      caller: &str,
                      extra: &[(&str, String)],
                      body: Option<(Vec<u8>, &'static str)>| {
        let mut req = match method {
            Method::Get | Method::Ws => client.get(url),
            Method::Post => client.post(url),
        };
        req = req
            .header(HEADER_APP_INSTANCE_ID, caller)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID);
        for (k, v) in extra {
            req = req.header(*k, v.as_str());
        }
        if let Some((bytes, ct)) = body {
            req = req.header(axum::http::header::CONTENT_TYPE, ct).body(bytes);
        }
        req
    };

    // 2-5. Negative security matrix across every ProtectedPaired route.
    let pastes_before = srv.paste_dao.get_paste_data_list(20).unwrap().len();
    for case in &table {
        match case.method {
            Method::Ws => {
                // Ratcheted v4 plaintext -> 426 Upgrade Required.
                let ws_v4 = format!(
                    "ws://127.0.0.1:{}/ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
                    srv.port
                );
                match tokio_tungstenite::connect_async(&ws_v4).await.unwrap_err() {
                    tokio_tungstenite::tungstenite::Error::Http(resp) => {
                        assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED, "{}", case.name);
                    }
                    other => panic!("{}: expected HTTP 426, got {other:?}", case.name),
                }
                // Anonymous TLS -> 401 Unauthorized.
                let resp = anon_tls
                    .get(srv.https_url(&format!(
                        "ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1"
                    )))
                    .send()
                    .await
                    .unwrap();
                let (status, fail) = decode_fail(resp).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{}", case.name);
                assert_eq!(
                    fail.error_code,
                    StandardErrorCode::UNTRUSTED_IDENTITY.code(),
                    "{}",
                    case.name
                );
                // Impersonating mTLS -> 400 NOT_MATCH_APP_INSTANCE_ID.
                let resp = peer_a_tls_client
                    .get(srv.https_url(&format!(
                        "ws/sync?appInstanceId={PEER_B_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1"
                    )))
                    .send()
                    .await
                    .unwrap();
                let (status, fail) = decode_fail(resp).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{}", case.name);
                assert_eq!(
                    fail.error_code,
                    StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code(),
                    "{}",
                    case.name
                );
                // Legacy v3 plaintext without authVersion=1 -> immediately closed with 1008 POLICY.
                let ws_unauth = format!(
                    "ws://127.0.0.1:{}/ws/sync?appInstanceId={PEER_V3_ID}&targetAppInstanceId={SERVER_ID}",
                    srv.port
                );
                let (mut ws, _) = tokio_tungstenite::connect_async(&ws_unauth).await.unwrap();
                let first = ws.next().await.unwrap().unwrap();
                match first {
                    TungsteniteMessage::Close(Some(frame)) => {
                        assert_eq!(
                            u16::from(frame.code),
                            axum::extract::ws::close_code::POLICY,
                            "{}: unauthenticated WS must close with POLICY (1008)",
                            case.name
                        );
                    }
                    other => panic!(
                        "{}: expected WS Close(1008) for unauthenticated WS, got {other:?}",
                        case.name
                    ),
                }
                continue;
            }
            Method::Get | Method::Post => {}
        }

        let body_opt =
            matches!(case.method, Method::Post).then(|| (case.body.clone(), case.content_type));

        // 2. Ratcheted v4 peer over plaintext -> 426 Upgrade Required + Upgrade: TLS/1.3.
        let resp = build_http(
            &plain,
            srv.http_url(&case.request_path),
            case.method,
            PEER_A_ID,
            &case.extra_headers,
            body_opt.clone(),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(
            resp.headers()[axum::http::header::UPGRADE],
            "TLS/1.3",
            "{}",
            case.name
        );
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED, "{}", case.name);
        assert_eq!(
            fail.error_code,
            StandardErrorCode::UNTRUSTED_IDENTITY.code(),
            "{}",
            case.name
        );

        // 3. Anonymous TLS -> 401 Unauthorized.
        let resp = build_http(
            &anon_tls,
            srv.https_url(&case.request_path),
            case.method,
            PEER_A_ID,
            &case.extra_headers,
            body_opt.clone(),
        )
        .send()
        .await
        .unwrap();
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{}", case.name);
        assert_eq!(
            fail.error_code,
            StandardErrorCode::UNTRUSTED_IDENTITY.code(),
            "{}",
            case.name
        );

        // 4. Impersonating mTLS (PEER_A_ID cert claiming PEER_B_ID) -> 400 NOT_MATCH_APP_INSTANCE_ID.
        let resp = build_http(
            &peer_a_tls_client,
            srv.https_url(&case.request_path),
            case.method,
            PEER_B_ID,
            &case.extra_headers,
            body_opt.clone(),
        )
        .send()
        .await
        .unwrap();
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", case.name);
        assert_eq!(
            fail.error_code,
            StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code(),
            "{}",
            case.name
        );

        // 5. Legacy v3 peer over plaintext WITHOUT `secure: 1` while enable_encrypt_sync = true.
        let resp = build_http(
            &plain,
            srv.http_url(&case.request_path),
            case.method,
            PEER_V3_ID,
            &case.extra_headers,
            body_opt,
        )
        .send()
        .await
        .unwrap();
        match case.v3_plaintext {
            V3PlaintextPolicy::RejectDecryptFail => {
                let (status, fail) = decode_fail(resp).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{}", case.name);
                assert_eq!(
                    fail.error_code,
                    StandardErrorCode::DECRYPT_FAIL.code(),
                    "{}",
                    case.name
                );
            }
            V3PlaintextPolicy::IgnoreSyncInfoMutation => {
                assert_eq!(resp.status(), StatusCode::OK, "{}", case.name);
                // Forged port 55555 must NOT have been applied to PEER_V3_ID.
                let info = srv
                    .sync_manager
                    .get_sync_handler(PEER_V3_ID)
                    .unwrap()
                    .current_sync_runtime_info();
                assert_ne!(info.port, 55555, "{}", case.name);
            }
            V3PlaintextPolicy::AllowPlaintext => {
                assert_eq!(resp.status(), StatusCode::OK, "{}", case.name);
            }
            V3PlaintextPolicy::RejectUnauthenticatedWs => unreachable!(),
        }
    }

    // Confirm unencrypted attacks left zero side effects (no live paste, no icon).
    assert_eq!(
        srv.paste_dao.get_paste_data_list(20).unwrap().len(),
        pastes_before
    );
    assert!(
        !SourceIcon::new(&srv.paths, PEER_V3_ID, "TableIcon")
            .unwrap()
            .is_cached()
            .unwrap()
    );

    // Helper to issue a fresh control challenge for control POST routes.
    let issue_v3_challenge = || async {
        let resp = plain
            .get(srv.http_url("sync/control/challenge"))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let decrypted = v3_processor.decrypt(&resp.bytes().await.unwrap()).unwrap();
        serde_json::from_slice::<ControlChallenge>(&decrypted).unwrap()
    };
    let issue_v4_challenge = || async {
        let resp = peer_a_tls_client
            .get(srv.https_url("sync/control/challenge"))
            .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json::<ControlChallenge>().await.unwrap()
    };

    // Finalize the pre-created negative-test push session so PushSessionManager's active slot is
    // free for the full positive pass below (and also proves v3 chunk + complete works on it).
    {
        let resp = plain
            .post(srv.http_url("sync/file/push"))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .header(push_headers::PASTE_ID, neg_v3_session.paste_id.to_string())
            .header(push_headers::SESSION_TOKEN, &neg_v3_session.session_token)
            .header(push_headers::CHUNK_INDEX, "0")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(v3_processor.encrypt(b"hello"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = plain
            .post(srv.http_url("sync/paste/push/complete"))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .header(push_headers::PASTE_ID, neg_v3_session.paste_id.to_string())
            .header(push_headers::SESSION_TOKEN, &neg_v3_session.session_token)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // 6. Positive pass for legacy v3 WITH `secure: 1` (non-destructive routes in table order:
    //    push prepare -> file/push -> complete, then destructive notifyRemove).
    let mut active_v3_session: Option<PushPrepareResponse> = None;
    for run_destructive in [false, true] {
        for case in table.iter().filter(|c| c.destructive == run_destructive) {
            if matches!(case.method, Method::Ws) {
                let ws_v3 = format!(
                    "ws://127.0.0.1:{}/ws/sync?appInstanceId={PEER_V3_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
                    srv.port
                );
                let (_ws, resp) = tokio_tungstenite::connect_async(&ws_v3).await.unwrap();
                assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
                continue;
            }
            let (v3_body, v3_headers): (Option<Vec<u8>>, Vec<(&'static str, String)>) =
                match case.policy_key {
                    "/sync/control/notifyExit" => {
                        let ch3 = issue_v3_challenge().await;
                        let req3 = serde_json::to_vec(&AuthenticatedControlRequest {
                            challenge_id: ch3.id,
                            challenge_nonce: ch3.nonce,
                            target_app_instance_id: SERVER_ID.into(),
                            operation: ControlOperation::NotifyExit,
                        })
                        .unwrap();
                        (Some(req3), vec![])
                    }
                    "/sync/control/notifyRemove" => {
                        let ch3 = issue_v3_challenge().await;
                        let req3 = serde_json::to_vec(&AuthenticatedControlRequest {
                            challenge_id: ch3.id,
                            challenge_nonce: ch3.nonce,
                            target_app_instance_id: SERVER_ID.into(),
                            operation: ControlOperation::NotifyRemove,
                        })
                        .unwrap();
                        (Some(req3), vec![])
                    }
                    PUSH_PREPARE_PATH if !case.extra_headers.is_empty() => (
                        Some(serde_json::to_vec(&make_push_file_paste(701, PEER_V3_ID)).unwrap()),
                        case.extra_headers.clone(),
                    ),
                    FILE_PUSH_PATH => {
                        let s = active_v3_session
                            .as_ref()
                            .expect("v3 push session prepared");
                        (
                            Some(case.body.clone()),
                            vec![
                                (push_headers::PASTE_ID, s.paste_id.to_string()),
                                (push_headers::SESSION_TOKEN, s.session_token.clone()),
                                (push_headers::CHUNK_INDEX, "0".into()),
                            ],
                        )
                    }
                    PUSH_COMPLETE_PATH => {
                        let s = active_v3_session
                            .as_ref()
                            .expect("v3 push session prepared");
                        (
                            Some(Vec::new()),
                            vec![
                                (push_headers::PASTE_ID, s.paste_id.to_string()),
                                (push_headers::SESSION_TOKEN, s.session_token.clone()),
                            ],
                        )
                    }
                    "/sync/heartbeat/syncInfo" => (
                        Some(serde_json::to_vec(&sample_peer_sync_info(PEER_V3_ID)).unwrap()),
                        vec![],
                    ),
                    _ => (
                        matches!(case.method, Method::Post).then(|| case.body.clone()),
                        case.extra_headers.clone(),
                    ),
                };

            let v3_wire_body = v3_body.map(|bytes| {
                if case.v3_secure_empty_body {
                    (Vec::new(), "application/json")
                } else {
                    (v3_processor.encrypt(&bytes), "application/json")
                }
            });
            let resp_v3 = build_http(
                &plain,
                srv.http_url(&case.request_path),
                case.method,
                PEER_V3_ID,
                &v3_headers,
                v3_wire_body,
            )
            .header(HEADER_SECURE, "1")
            .send()
            .await
            .unwrap();
            assert_eq!(
                resp_v3.status(),
                StatusCode::OK,
                "v3 secure:1 failed on {}",
                case.name
            );
            assert_eq!(
                resp_v3
                    .headers()
                    .get(HEADER_SECURE)
                    .map(axum::http::HeaderValue::as_bytes),
                Some(b"1".as_slice()),
                "v3 secure:1 response must be encrypted on {}",
                case.name
            );
            if case.policy_key == PUSH_PREPARE_PATH && !case.extra_headers.is_empty() {
                let decrypted = v3_processor
                    .decrypt(&resp_v3.bytes().await.unwrap())
                    .unwrap();
                active_v3_session = Some(serde_json::from_slice(&decrypted).unwrap());
            } else if case.policy_key == PUSH_COMPLETE_PATH {
                let decrypted = v3_processor
                    .decrypt(&resp_v3.bytes().await.unwrap())
                    .unwrap();
                let done: PushCompleteResponse = serde_json::from_slice(&decrypted).unwrap();
                assert!(done.is_complete(), "{}", case.name);
                active_v3_session = None;
            }
        }
    }

    // 7. Positive pass for authenticated v4 mTLS WITHOUT `secure: 1` (non-destructive routes in
    //    table order: push prepare -> file/push -> complete, then destructive notifyRemove).
    let mut active_v4_session: Option<PushPrepareResponse> = None;
    for run_destructive in [false, true] {
        for case in table.iter().filter(|c| c.destructive == run_destructive) {
            if matches!(case.method, Method::Ws) {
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
                let ws_v4 = format!(
                    "wss://127.0.0.1:{}/ws/sync?appInstanceId={PEER_A_ID}&targetAppInstanceId={SERVER_ID}&authVersion=1",
                    srv.port
                );
                let (_ws, resp) = tokio_tungstenite::client_async(&ws_v4, tls_stream)
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
                continue;
            }
            type HeaderList = Vec<(&'static str, String)>;
            type RequestBody = (Vec<u8>, &'static str);
            let (v4_body, v4_headers): (Option<RequestBody>, HeaderList) = match case.policy_key {
                "/sync/control/notifyExit" => {
                    let ch4 = issue_v4_challenge().await;
                    let req4 = serde_json::to_vec(&AuthenticatedControlRequest {
                        challenge_id: ch4.id,
                        challenge_nonce: ch4.nonce,
                        target_app_instance_id: SERVER_ID.into(),
                        operation: ControlOperation::NotifyExit,
                    })
                    .unwrap();
                    (Some((req4, "application/json")), vec![])
                }
                "/sync/control/notifyRemove" => {
                    let ch4 = issue_v4_challenge().await;
                    let req4 = serde_json::to_vec(&AuthenticatedControlRequest {
                        challenge_id: ch4.id,
                        challenge_nonce: ch4.nonce,
                        target_app_instance_id: SERVER_ID.into(),
                        operation: ControlOperation::NotifyRemove,
                    })
                    .unwrap();
                    (Some((req4, "application/json")), vec![])
                }
                PUSH_PREPARE_PATH if !case.extra_headers.is_empty() => (
                    Some((
                        serde_json::to_vec(&make_push_file_paste(702, PEER_A_ID)).unwrap(),
                        "application/json",
                    )),
                    case.extra_headers.clone(),
                ),
                PUSH_PREPARE_PATH => (
                    Some((
                        serde_json::to_vec(&PasteData {
                            id: 703,
                            app_instance_id: PEER_A_ID.into(),
                            paste_type: PasteType::TEXT.code,
                            paste_appear_item: Some(PasteItem::Text(create::text(
                                Vec::new(),
                                "mtls-live-table-paste".into(),
                                None,
                            ))),
                            ..PasteData::default()
                        })
                        .unwrap(),
                        "application/json",
                    )),
                    vec![],
                ),
                FILE_PUSH_PATH => {
                    let s = active_v4_session
                        .as_ref()
                        .expect("v4 push session prepared");
                    (
                        Some((case.body.clone(), case.content_type)),
                        vec![
                            (push_headers::PASTE_ID, s.paste_id.to_string()),
                            (push_headers::SESSION_TOKEN, s.session_token.clone()),
                            (push_headers::CHUNK_INDEX, "0".into()),
                        ],
                    )
                }
                PUSH_COMPLETE_PATH => {
                    let s = active_v4_session
                        .as_ref()
                        .expect("v4 push session prepared");
                    (
                        Some((Vec::new(), "application/json")),
                        vec![
                            (push_headers::PASTE_ID, s.paste_id.to_string()),
                            (push_headers::SESSION_TOKEN, s.session_token.clone()),
                        ],
                    )
                }
                "/sync/heartbeat/syncInfo" => (
                    Some((
                        serde_json::to_vec(&sample_peer_sync_info(PEER_A_ID)).unwrap(),
                        "application/json",
                    )),
                    vec![],
                ),
                _ => (
                    matches!(case.method, Method::Post)
                        .then(|| (case.body.clone(), case.content_type)),
                    case.extra_headers.clone(),
                ),
            };

            let resp_v4 = build_http(
                &peer_a_tls_client,
                srv.https_url(&case.request_path),
                case.method,
                PEER_A_ID,
                &v4_headers,
                v4_body,
            )
            .send()
            .await
            .unwrap();
            assert_eq!(
                resp_v4.status(),
                StatusCode::OK,
                "v4 mTLS failed on {}",
                case.name
            );
            assert!(
                resp_v4.headers().get(HEADER_SECURE).is_none(),
                "v4 mTLS response must not set AES secure header on {}",
                case.name
            );
            if case.policy_key == PUSH_PREPARE_PATH && !case.extra_headers.is_empty() {
                active_v4_session = Some(resp_v4.json().await.unwrap());
            } else if case.policy_key == PUSH_COMPLETE_PATH {
                let done: PushCompleteResponse = resp_v4.json().await.unwrap();
                assert!(done.is_complete(), "{}", case.name);
                active_v4_session = None;
            }
        }
    }

    srv.stop().await;
}

/// Aligns desktop with `crosspaste-mobile` PR #2848 across all 10 protected data routes:
/// 1. Unpaired LAN hosts (missing or unknown `appInstanceId`) receive `NOT_FOUND_APP_INSTANCE_ID`
///    under BOTH `enableEncryptSync = false` and `enableEncryptSync = true` (never leaking config).
/// 2. An `UNVERIFIED` peer with a live `SyncHandler` (default `allow_send`/`allow_receive = true`)
///    but NO pairing credentials in `SecureStore` is rejected with `DECRYPT_FAIL` under BOTH
///    `enableEncryptSync = false` and `enableEncryptSync = true` (with or without `secure: 1`).
/// 3. Deleting a paired peer's crypt public key while its `SyncHandler` still exists immediately
///    blocks access with `DECRYPT_FAIL` even when `enableEncryptSync = false`.
/// 4. Under `enableEncryptSync = true`, `secure: 0` on all 10 routes and forged `secure: 1`
///    corrupt ciphertext on body-bearing POST routes fail with `400 DECRYPT_FAIL` and zero side
///    effects; anonymous TLS with spoofed `secure: 1` fails with `401 UNTRUSTED_IDENTITY`.
#[tokio::test]
async fn paired_credentials_unverified_handler_and_corrupt_ciphertext_matrix() {
    use crosspaste_core::dto::pull::{FILE_PULL_PATH, PullFileRequest};
    use crosspaste_core::dto::push::{
        FILE_PUSH_PATH, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH, PushPrepareResponse,
        headers as push_headers,
    };
    use crosspaste_core::paste::{
        FileInfoTree, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_storage::paste::SourceIcon;

    const PEER_UNVERIFIED_ID: &str = "peer-unverified-handler-only";
    const PEER_REVOKED_ID: &str = "peer-revoked-credentials";

    let srv = DualStackServer::start(None).await;
    let peer_v3_keys = srv.pair_peer(PEER_V3_ID, None);

    // Register an UNVERIFIED nearby/pending peer that has a live SyncHandler (default
    // allow_send=true, allow_receive=true) but NO crypt public key in SecureStore.
    srv.sync_manager
        .upsert_unpaired_sync_info(&sample_peer_sync_info(PEER_UNVERIFIED_ID))
        .await;
    // Register a previously-paired peer, then revoke its crypt key while its handler stays live.
    srv.pair_peer(PEER_REVOKED_ID, None);
    srv.sync_manager
        .trust_sync_info(&sample_peer_sync_info(PEER_REVOKED_ID), None, None);
    for peer_id in [PEER_UNVERIFIED_ID, PEER_REVOKED_ID] {
        for _ in 0..50 {
            if srv.sync_manager.get_sync_handler(peer_id).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            srv.sync_manager.get_sync_handler(peer_id).is_some(),
            "SyncHandler for {peer_id} did not register"
        );
    }
    srv.secure_store
        .delete_crypt_public_key(PEER_REVOKED_ID)
        .unwrap();

    // Seed local text paste, local file paste, and source icon.
    let seeded_text = PasteData {
        app_instance_id: SERVER_ID.into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            "paired-only-secret".into(),
            None,
        ))),
        ..PasteData::default()
    };
    srv.paste_dao
        .create_paste_data(&seeded_text, Some(paste_state::LOADED))
        .unwrap();
    let file_dir = srv._temp_dir.path().join("matrix-seed-file");
    std::fs::create_dir_all(&file_dir).unwrap();
    std::fs::write(file_dir.join("seed.bin"), b"secret-file-chunk").unwrap();
    let file_item = create::files(
        Vec::new(),
        Some(file_dir.to_str().unwrap().into()),
        vec!["seed.bin".into()],
        [(
            "seed.bin".into(),
            FileInfoTree::File {
                size: 17,
                hash: "matrix-seed.bin".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let seeded_file_id = srv
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: SERVER_ID.into(),
                paste_type: PasteType::FILE.code,
                size: file_item.size,
                hash: file_item.hash.clone(),
                paste_appear_item: Some(PasteItem::Files(file_item)),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    SourceIcon::new(&srv.paths, SERVER_ID, "SecretApp")
        .unwrap()
        .store(b"secret-icon-bytes")
        .unwrap();

    // Establish a real PushSession for PEER_V3_ID so even valid session headers cannot bypass
    // enableEncryptSync with `secure: 0` or forged ciphertext.
    let v3_client_store = SecureStore::new(
        Arc::new(peer_v3_keys),
        Arc::new(SqlSecureDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        ))),
    );
    v3_client_store
        .save_crypt_public_key(
            SERVER_ID,
            &srv.secure_store.secure_key_pair().crypt_public_key_bytes(),
        )
        .unwrap();
    let v3_processor = v3_client_store.get_message_processor(SERVER_ID).unwrap();
    let plain = plain_reqwest_client();
    let anon_tls = https_reqwest_client(srv.server_spki, None);

    let push_file_item = create::files(
        Vec::new(),
        Some("/tmp".into()),
        vec!["push.bin".into()],
        [(
            "push.bin".into(),
            FileInfoTree::File {
                size: 5,
                hash: "matrix-push-1".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let push_file_paste = PasteData {
        id: 801,
        app_instance_id: PEER_V3_ID.into(),
        paste_type: PasteType::FILE.code,
        size: push_file_item.size,
        hash: push_file_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(push_file_item)),
        ..PasteData::default()
    };
    let active_session: PushPrepareResponse = {
        let body = serde_json::to_vec(&push_file_paste).unwrap();
        let resp = plain
            .post(srv.http_url(PUSH_PREPARE_PATH.trim_start_matches('/')))
            .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
            .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
            .header(HEADER_SECURE, "1")
            .header(push_headers::SYNC_MODE, push_headers::SYNC_MODE_PUSH)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(v3_processor.encrypt(&body))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let decrypted = v3_processor.decrypt(&resp.bytes().await.unwrap()).unwrap();
        serde_json::from_slice(&decrypted).unwrap()
    };

    let live_paste_body = serde_json::to_vec(&PasteData {
        id: 802,
        app_instance_id: PEER_UNVERIFIED_ID.into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            "spoofed-unverified-paste".into(),
            None,
        ))),
        ..PasteData::default()
    })
    .unwrap();
    let pull_file_body = serde_json::to_vec(&PullFileRequest {
        id: seeded_file_id,
        chunk_index: 0,
    })
    .unwrap();

    struct DataRouteCase {
        label: &'static str,
        is_post: bool,
        path: &'static str,
        extra_headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
        content_type: &'static str,
    }

    let data_routes = vec![
        DataRouteCase {
            label: "GET /pull/icon/{source}",
            is_post: false,
            path: "pull/icon/SecretApp",
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
        },
        DataRouteCase {
            label: "GET /pull/paste",
            is_post: false,
            path: "pull/paste",
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
        },
        DataRouteCase {
            label: "GET /pull/pasteBatch",
            is_post: false,
            path: "pull/pasteBatch",
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
        },
        DataRouteCase {
            label: "GET /pull/pasteBatchById",
            is_post: false,
            path: "pull/pasteBatchById?afterId=0",
            extra_headers: vec![],
            body: vec![],
            content_type: "application/json",
        },
        DataRouteCase {
            label: "POST /pull/file",
            is_post: true,
            path: FILE_PULL_PATH.trim_start_matches('/'),
            extra_headers: vec![],
            body: pull_file_body,
            content_type: "application/json",
        },
        DataRouteCase {
            label: "POST /sync/paste (live)",
            is_post: true,
            path: PUSH_PREPARE_PATH.trim_start_matches('/'),
            extra_headers: vec![],
            body: live_paste_body.clone(),
            content_type: "application/json",
        },
        DataRouteCase {
            label: "POST /sync/paste (push prepare)",
            is_post: true,
            path: PUSH_PREPARE_PATH.trim_start_matches('/'),
            extra_headers: vec![(push_headers::SYNC_MODE, push_headers::SYNC_MODE_PUSH.into())],
            body: serde_json::to_vec(&push_file_paste).unwrap(),
            content_type: "application/json",
        },
        DataRouteCase {
            label: "POST /sync/file/push",
            is_post: true,
            path: FILE_PUSH_PATH.trim_start_matches('/'),
            extra_headers: vec![
                (push_headers::PASTE_ID, active_session.paste_id.to_string()),
                (
                    push_headers::SESSION_TOKEN,
                    active_session.session_token.clone(),
                ),
                (push_headers::CHUNK_INDEX, "0".into()),
            ],
            body: b"hello".to_vec(),
            content_type: "application/octet-stream",
        },
        DataRouteCase {
            label: "POST /sync/paste/push/complete",
            is_post: true,
            path: PUSH_COMPLETE_PATH.trim_start_matches('/'),
            extra_headers: vec![
                (push_headers::PASTE_ID, active_session.paste_id.to_string()),
                (
                    push_headers::SESSION_TOKEN,
                    active_session.session_token.clone(),
                ),
            ],
            body: vec![],
            content_type: "application/json",
        },
        DataRouteCase {
            label: "POST /sync/icon/push/{source}",
            is_post: true,
            path: "sync/icon/push/EvilIcon",
            extra_headers: vec![],
            body: b"evil-icon".to_vec(),
            content_type: "application/octet-stream",
        },
    ];

    let send_case = |client: &reqwest::Client,
                     url: String,
                     case: &DataRouteCase,
                     caller: Option<&str>,
                     secure: Option<&str>,
                     body_override: Option<Vec<u8>>| {
        let mut req = if case.is_post {
            client.post(url)
        } else {
            client.get(url)
        };
        if let Some(caller) = caller {
            req = req.header(HEADER_APP_INSTANCE_ID, caller);
        }
        req = req.header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID);
        if let Some(secure) = secure {
            req = req.header(HEADER_SECURE, secure);
        }
        for (k, v) in &case.extra_headers {
            req = req.header(*k, v.as_str());
        }
        if case.is_post {
            let payload = body_override.unwrap_or_else(|| case.body.clone());
            req = req
                .header(axum::http::header::CONTENT_TYPE, case.content_type)
                .body(payload);
        }
        req
    };

    let pastes_before = srv.paste_dao.get_paste_data_list(20).unwrap().len();

    // 1 & 2. Under BOTH enableEncryptSync=false and enableEncryptSync=true:
    // - Unpaired LAN strangers (missing or unknown appInstanceId) -> 400 NOT_FOUND_APP_INSTANCE_ID.
    // - UNVERIFIED handler-only peer (with or without `secure: 1`) -> 400 DECRYPT_FAIL.
    for encrypt_enabled in [false, true] {
        srv.config_manager
            .update(|cfg| cfg.sync.enable_encrypt_sync = encrypt_enabled)
            .unwrap();
        for case in &data_routes {
            for stranger in [None, Some("unpaired-lan-host")] {
                let resp = send_case(&plain, srv.http_url(case.path), case, stranger, None, None)
                    .send()
                    .await
                    .unwrap();
                let (status, fail) = decode_fail(resp).await;
                assert_eq!(
                    status,
                    StatusCode::BAD_REQUEST,
                    "{} (encrypt={encrypt_enabled}, stranger={stranger:?})",
                    case.label
                );
                assert_eq!(
                    fail.error_code,
                    StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID.code(),
                    "{} (encrypt={encrypt_enabled}, stranger={stranger:?}) must return NOT_FOUND_APP_INSTANCE_ID without leaking enableEncryptSync",
                    case.label
                );
            }
            for secure_opt in [None, Some("1")] {
                let resp = send_case(
                    &plain,
                    srv.http_url(case.path),
                    case,
                    Some(PEER_UNVERIFIED_ID),
                    secure_opt,
                    None,
                )
                .send()
                .await
                .unwrap();
                let (status, fail) = decode_fail(resp).await;
                assert_eq!(
                    status,
                    StatusCode::BAD_REQUEST,
                    "{} (encrypt={encrypt_enabled}, unverified secure={secure_opt:?})",
                    case.label
                );
                assert_eq!(
                    fail.error_code,
                    StandardErrorCode::DECRYPT_FAIL.code(),
                    "{} (encrypt={encrypt_enabled}, unverified secure={secure_opt:?}) must reject handler-only peer with DECRYPT_FAIL",
                    case.label
                );
            }
        }
    }

    // 3. Revoked-key peer (still has SyncHandler) is immediately blocked even when
    //    enableEncryptSync = false.
    srv.config_manager
        .update(|cfg| cfg.sync.enable_encrypt_sync = false)
        .unwrap();
    for case in &data_routes {
        let resp = send_case(
            &plain,
            srv.http_url(case.path),
            case,
            Some(PEER_REVOKED_ID),
            None,
            None,
        )
        .send()
        .await
        .unwrap();
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "revoked {}", case.label);
        assert_eq!(
            fail.error_code,
            StandardErrorCode::DECRYPT_FAIL.code(),
            "revoked peer on {} must fail with DECRYPT_FAIL even when enableEncryptSync=false",
            case.label
        );
    }

    // 4. With enableEncryptSync = true:
    //    - `secure: 0` fails with 400 DECRYPT_FAIL across all 10 routes.
    //    - Forged `secure: 1` with malformed 23-byte ciphertext (non-AES-block length) fails
    //      deterministically with 400 DECRYPT_FAIL across body-bearing POST routes.
    //    - Anonymous TLS with spoofed `secure: 1` fails with 401 UNTRUSTED_IDENTITY.
    srv.config_manager
        .update(|cfg| cfg.sync.enable_encrypt_sync = true)
        .unwrap();
    for case in &data_routes {
        let resp = send_case(
            &plain,
            srv.http_url(case.path),
            case,
            Some(PEER_V3_ID),
            Some("0"),
            None,
        )
        .send()
        .await
        .unwrap();
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "secure=0 {}", case.label);
        assert_eq!(
            fail.error_code,
            StandardErrorCode::DECRYPT_FAIL.code(),
            "secure=0 on {} must return DECRYPT_FAIL",
            case.label
        );
    }

    let forged_body: Vec<u8> = (0..23u8)
        .map(|i| i.wrapping_mul(7).wrapping_add(3))
        .collect();
    for case in data_routes
        .iter()
        .filter(|c| c.is_post && c.path != PUSH_COMPLETE_PATH.trim_start_matches('/'))
    {
        let resp = send_case(
            &plain,
            srv.http_url(case.path),
            case,
            Some(PEER_V3_ID),
            Some("1"),
            Some(forged_body.clone()),
        )
        .send()
        .await
        .unwrap();
        let (status, fail) = decode_fail(resp).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "forged secure=1 {}",
            case.label
        );
        assert_eq!(
            fail.error_code,
            StandardErrorCode::DECRYPT_FAIL.code(),
            "forged secure=1 on {} must return DECRYPT_FAIL",
            case.label
        );
    }

    let anon_spoofed_resp = anon_tls
        .post(srv.https_url(PUSH_PREPARE_PATH.trim_start_matches('/')))
        .header(HEADER_APP_INSTANCE_ID, PEER_V3_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .header(HEADER_SECURE, "1")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(live_paste_body)
        .send()
        .await
        .unwrap();
    let (anon_status, anon_fail) = decode_fail(anon_spoofed_resp).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        anon_fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    // Zero side effects from all blocked attempts.
    assert_eq!(
        srv.paste_dao.get_paste_data_list(20).unwrap().len(),
        pastes_before
    );
    for peer_id in [
        "unpaired-lan-host",
        PEER_UNVERIFIED_ID,
        PEER_REVOKED_ID,
        PEER_V3_ID,
    ] {
        assert!(
            !SourceIcon::new(&srv.paths, peer_id, "EvilIcon")
                .unwrap()
                .is_cached()
                .unwrap(),
            "blocked icon push for {peer_id} must not write icon"
        );
    }

    srv.stop().await;
}

/// Regression test for P2-4: plaintext `PasteClient` must NEVER follow HTTP 3xx redirects on
/// `/sync/syncInfo`, `/sync/telnet`, `/sync/heartbeat`, `/sync/showPairingCode`, `/pull/paste/*`,
/// or any other LAN route (preventing SSRF and cross-host identity borrowing).
#[tokio::test]
async fn plaintext_paste_client_never_follows_http_302_redirects() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::Request;
    use axum::http::header;
    use axum::routing::get;

    use crate::net::client_api::sync::SyncClientApi;
    use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
    use crate::net::paste_client::{DEFAULT_TIMEOUT, Target};
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::net::telnet_helper::{FAST_TIMEOUT, TelnetHelper};

    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_router = Router::new().fallback({
        let hits = target_hits.clone();
        move || {
            let hits = hits.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }
    });
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target_listener.local_addr().unwrap().port();
    let target_task = tokio::spawn(async move {
        let _ = axum::serve(target_listener, target_router).await;
    });

    let redirect_router = Router::new().route(
        "/{*path}",
        get(move |req: Request| async move {
            let uri_path = req
                .uri()
                .path_and_query()
                .map(|pq| pq.as_str())
                .unwrap_or("/");
            (
                StatusCode::FOUND,
                [(
                    header::LOCATION,
                    format!("http://127.0.0.1:{target_port}{uri_path}"),
                )],
            )
        }),
    );
    let redirect_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_port = redirect_listener.local_addr().unwrap().port();
    let redirect_task = tokio::spawn(async move {
        let _ = axum::serve(redirect_listener, redirect_router).await;
    });

    let db = Arc::new(Database::open_in_memory().unwrap());
    let secure_store = Arc::new(SecureStore::with_tls_identity(
        Arc::new(SecureKeyPair::generate()),
        Arc::new(TlsIdentity::generate()),
        Arc::new(SqlSecureDao::new(db)),
    ));
    let peer_keys = SecureKeyPair::generate();
    secure_store
        .save_crypt_public_key(PEER_V3_ID, &peer_keys.crypt_public_key_bytes())
        .unwrap();

    let paste_client = Arc::new(PasteClient::new(SERVER_ID.into(), secure_store.clone()));
    let sync_client_api = SyncClientApi::new(paste_client.clone());
    let network_ifaces = Arc::new(NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery: false,
            network_interfaces: Vec::new(),
        },
        Box::new(Vec::new),
    ));
    let (_, port_rx) = tokio::sync::watch::channel(0u16);
    let endpoint_factory = crate::endpoint_info_factory::EndpointInfoFactory::new(
        port_rx,
        crate::platform_utils::platform().clone(),
    );
    let sync_info_factory = Arc::new(SyncInfoFactory::new(
        crate::app_info_factory::create_app_info(SERVER_ID.into()),
        endpoint_factory,
    ));
    let telnet_helper = TelnetHelper::new(network_ifaces, paste_client.clone(), sync_info_factory);

    let redirect_host = HostAndPort::new("127.0.0.1", redirect_port);

    // Direct plaintext GETs across sync/pull paths must return 302 untouched without following.
    for path in [
        "sync/syncInfo",
        "sync/telnet",
        "sync/heartbeat",
        "sync/showPairingCode",
        "pull/paste/1",
    ] {
        let resp = paste_client
            .get(
                Some(Target {
                    app_instance_id: PEER_V3_ID,
                    secure: false,
                }),
                &redirect_host.url(path),
                DEFAULT_TIMEOUT,
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status,
            StatusCode::FOUND,
            "plaintext GET /{path} must not follow 302 redirect"
        );
    }

    // High-level APIs (which use TLS-First -> plaintext fallback) must also refuse to follow 302.
    assert!(sync_client_api.sync_info(&redirect_host).await.is_err());
    assert!(
        sync_client_api
            .heartbeat(None, PEER_V3_ID, &redirect_host)
            .await
            .is_err()
    );
    assert!(
        sync_client_api
            .show_pairing_code(&redirect_host)
            .await
            .is_err()
    );
    assert!(
        telnet_helper
            .telnet("127.0.0.1", redirect_port, FAST_TIMEOUT)
            .await
            .is_none()
    );

    assert_eq!(
        target_hits.load(Ordering::SeqCst),
        0,
        "redirect target server must receive zero requests from plaintext PasteClient"
    );

    redirect_task.abort();
    target_task.abort();
}
