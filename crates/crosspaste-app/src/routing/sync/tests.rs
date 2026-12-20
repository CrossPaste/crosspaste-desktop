use axum::middleware;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_crypto::SecureKeyPair;
use crosspaste_storage::sync::sync_state;

use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::{Body, Bytes};
use tower::ServiceExt;

use super::test_support::{Fixture, LOCAL_ADDRESS, fixture_with};
use super::*;
use crate::net::HostAndPort;
use crate::net::client_api::{ClientApiError, ClientApiResult, request_json};
use crate::net::paste_client::HEADER_SECURE;
use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
use crate::net::plugin::server_encryption::server_encryption;
use crate::pairing::acceptance_window::{DEFAULT_WINDOW_DURATION_MILLIS, WindowOpenSource};
use crate::server::PasteServer;
use crosspaste_core::dto::secure::{TrustRequest, TrustResponse};
use crosspaste_crypto::key_pair::decode_public_key;

const SERVER_ID: &str = "desktop";
const PEER_ID: &str = "phone";

struct Server {
    _server: PasteServer,
    fixture: Fixture,
    server_store: Arc<SecureStore>,
    peer_store: Arc<SecureStore>,
    peer: PasteClient,
    to: HostAndPort,
    port: u16,
}

/// This device's sync routes behind the encryption layer.
fn app(fixture: &Fixture, server_store: &Arc<SecureStore>) -> axum::Router {
    sync_routing(fixture.routing.clone()).layer(middleware::from_fn_with_state(
        server_store.clone(),
        server_encryption,
    ))
}

/// This device's sync routes, served, and a peer it trusts.
async fn server() -> Server {
    server_with(true).await
}

async fn server_with(enable_discovery: bool) -> Server {
    let server_store = Arc::new(SecureStore::in_memory());
    let peer_store = Arc::new(SecureStore::in_memory());
    trust(&server_store, PEER_ID, peer_store.secure_key_pair());
    trust(&peer_store, SERVER_ID, server_store.secure_key_pair());
    let fixture = fixture_with(SERVER_ID, server_store.clone(), enable_discovery);
    let server = PasteServer::new(0, app(&fixture, &server_store), fixture.port.clone());
    let port = server.start().await.unwrap();
    Server {
        _server: server,
        fixture,
        server_store,
        peer: PasteClient::new(PEER_ID.into(), peer_store.clone()),
        peer_store,
        to: HostAndPort::new(LOCAL_ADDRESS, port),
        port,
    }
}

fn trust(store: &SecureStore, peer: &str, key_pair: &SecureKeyPair) {
    store
        .save_crypt_public_key(peer, &key_pair.crypt_public_key_bytes())
        .unwrap();
}

fn target(app_instance_id: &str, secure: bool) -> Option<Target<'_>> {
    Some(Target {
        app_instance_id,
        secure,
    })
}

fn failure(code: StandardErrorCode) -> ClientApiError {
    ClientApiError::Failure(FailResponse {
        error_code: code.code(),
        message: code.name().into(),
    })
}

/// The peer's own `SyncInfo`, with an address on the loopback network it dials from.
fn peer_sync_info(app_instance_id: &str) -> SyncInfo {
    serde_json::from_value(serde_json::json!({
        "appInfo": {"appInstanceId": app_instance_id, "appVersion": "2.3.1",
                    "appRevision": "Unknown", "userName": "geek", "pairingVersion": 3},
        "endpointInfo": {"deviceId": "pixel", "deviceName": "Pixel 8a",
            "platform": {"name": "Android", "arch": "aarch64", "bitMode": 64, "version": "16"},
            "hostInfoList": [{"networkPrefixLength": 24, "hostAddress": "192.168.1.20"},
                             {"networkPrefixLength": 8, "hostAddress": "127.0.0.9"}],
            "port": 13130}
    }))
    .unwrap()
}

impl Server {
    async fn heartbeat(&self, target_id: &str) -> ClientApiResult<i32> {
        let url = self.to.url("sync/heartbeat");
        request_json(
            self.peer
                .get(target(target_id, false), &url, DEFAULT_TIMEOUT)
                .await,
        )
    }

    async fn heartbeat_sync_info(
        &self,
        sync_info: &SyncInfo,
        secure: bool,
    ) -> ClientApiResult<i32> {
        let url = self.to.url("sync/heartbeat/syncInfo");
        let sent = self
            .peer
            .post(sync_info, target(SERVER_ID, secure), &url, DEFAULT_TIMEOUT)
            .await;
        request_json(sent)
    }
}

#[tokio::test]
async fn telnet_answers_the_version_and_identity() {
    let server = server().await;
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(server.to.url("sync/telnet"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["appInstanceId"], SERVER_ID);
    assert_eq!(response.text().await.unwrap(), "3");
}

#[tokio::test]
async fn telnet_hint_refreshes_only_a_paired_caller_at_its_request_address() {
    use crate::net::ws::{WsClientConnector, ws_routing};
    use crate::sync::test_support::{Device, LOOPBACK, REFUSING, closed_port, host, wait_until};

    let local = Device::new("local");
    let peer = Device::new("peer");
    let unknown = Device::new("unknown");
    local.pair(&peer);
    let closed = closed_port().await;
    let original = local.know(
        &peer,
        closed,
        vec![host(LOOPBACK, 0)],
        sync_state::DISCONNECTED,
        Some(LOOPBACK),
    );
    let manager = local.sync_manager();
    let local_server = local.serve_routes(manager.clone(), Router::new()).await;
    manager.start();
    wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;

    let peer_ws = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let peer_server = peer
        .serve_routes(peer.sync_manager(), ws_routing(peer_ws.clone()))
        .await;
    let url = HostAndPort::new(LOOPBACK, local_server.port).url("sync/telnet");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut advertised = peer
        .sync_info_factory
        .create_sync_info(vec![host(REFUSING, 0)])
        .await;
    advertised.endpoint_info.device_name = "Unverified name".into();

    let probe = |id: &str, encoded: String| {
        client
            .get(&url)
            .header(HEADER_APP_INSTANCE_ID, id)
            .header(sync_info_header::HEADER, encoded)
            .send()
    };
    for (id, encoded) in [
        (peer.id(), "invalid base64".into()),
        (
            unknown.id(),
            sync_info_header::encode(
                &unknown
                    .sync_info_factory
                    .create_sync_info(vec![host(LOOPBACK, 0)])
                    .await,
            )
            .unwrap(),
        ),
        (unknown.id(), sync_info_header::encode(&advertised).unwrap()),
        (peer.id(), sync_info_header::encode(&advertised).unwrap()),
    ] {
        let response = probe(id, encoded).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[HEADER_APP_INSTANCE_ID], local.id());
        assert_eq!(
            response.text().await.unwrap(),
            sync_api::VERSION.to_string()
        );
    }
    assert_eq!(local.stored(peer.id()), original);
    assert!(
        local
            .dao
            .get_sync_runtime_info(unknown.id())
            .unwrap()
            .is_none()
    );
    advertised
        .endpoint_info
        .host_info_list
        .push(host(LOOPBACK, 0));
    assert_eq!(
        probe(peer.id(), sync_info_header::encode(&advertised).unwrap())
            .await
            .unwrap()
            .status(),
        200
    );
    wait_until(|| local.stored(peer.id()).port == i32::from(peer_server.port)).await;
    let updated = local.stored(peer.id());
    assert_eq!(updated.connect_state, sync_state::CONNECTED);
    assert_eq!(updated.device_name, original.device_name);
    assert!(
        updated
            .host_info_list
            .iter()
            .all(|host| host.host_address == LOOPBACK)
    );
    manager.stop();
    peer_ws.sessions().stop().await;
}

#[tokio::test]
async fn heartbeat_checks_the_target_before_the_key() {
    let server = server().await;
    assert_eq!(server.heartbeat(SERVER_ID).await, Ok(sync_api::VERSION));
    // Meant for another device at this address: never a key error.
    assert_eq!(
        server.heartbeat("other").await,
        Err(failure(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID))
    );
    server
        .server_store
        .delete_crypt_public_key(PEER_ID)
        .unwrap();
    assert_eq!(
        server.heartbeat("other").await,
        Err(failure(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID))
    );
    // Not trusted (any more): the peer goes back to pairing.
    assert_eq!(
        server.heartbeat(SERVER_ID).await,
        Err(failure(StandardErrorCode::DECRYPT_FAIL))
    );
}

#[tokio::test]
async fn heartbeat_requires_the_caller_id() {
    let server = server().await;
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(server.to.url("sync/heartbeat"))
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .send()
        .await
        .unwrap();
    let body: FailResponse = response.json().await.unwrap();
    assert_eq!(
        body.error_code,
        StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID.code()
    );
}

#[tokio::test]
async fn an_encrypted_sync_info_heartbeat_records_the_peer() {
    let server = server().await;
    // The peer claims another identity in the body: the authenticated one wins.
    let claimed = peer_sync_info("someone-else");
    assert_eq!(
        server.heartbeat_sync_info(&claimed, true).await,
        Ok(sync_api::VERSION)
    );
    let dao = &server.fixture.sync_runtime_info_dao;
    assert!(dao.get_sync_runtime_info("someone-else").unwrap().is_none());
    let stored = dao.get_sync_runtime_info(PEER_ID).unwrap().unwrap();
    assert_eq!(stored.device_name, "Pixel 8a");
    assert_eq!(stored.port, 13130);
    // Connected on its address in the subnet it reached this device on.
    assert_eq!(stored.connect_host_address.as_deref(), Some("127.0.0.9"));
    assert_eq!(stored.connect_state, sync_state::CONNECTED);
}

#[tokio::test]
async fn an_unencrypted_sync_info_heartbeat_is_not_believed() {
    let server = server().await;
    assert_eq!(
        server
            .heartbeat_sync_info(&peer_sync_info(PEER_ID), false)
            .await,
        Ok(sync_api::VERSION)
    );
    let dao = &server.fixture.sync_runtime_info_dao;
    assert!(dao.get_sync_runtime_info(PEER_ID).unwrap().is_none());
}

#[tokio::test]
async fn a_sync_info_heartbeat_with_diverged_keys_saves_nothing() {
    let server = server().await;
    trust(&server.peer_store, SERVER_ID, &SecureKeyPair::generate());
    // Usually DECRYPT_FAIL; about 1 in 256 wrong keys pass the padding check, and then
    // the body fails to decode instead. Either way nothing is saved.
    let result = server
        .heartbeat_sync_info(&peer_sync_info(PEER_ID), true)
        .await;
    assert!(result.is_err());
    let dao = &server.fixture.sync_runtime_info_dao;
    assert!(dao.get_sync_runtime_info(PEER_ID).unwrap().is_none());
}

/// A body no key decrypts (its length is not whole AES blocks) is always `DECRYPT_FAIL`.
#[tokio::test]
async fn an_undecryptable_sync_info_heartbeat_is_decrypt_fail() {
    let server = server().await;
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(server.to.url("sync/heartbeat/syncInfo"))
        .header(HEADER_APP_INSTANCE_ID, PEER_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .header(HEADER_SECURE, "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(vec![0u8; 33])
        .send()
        .await
        .unwrap();
    let body: FailResponse = response.json().await.unwrap();
    assert_eq!(body.error_code, StandardErrorCode::DECRYPT_FAIL.code());
    let dao = &server.fixture.sync_runtime_info_dao;
    assert!(dao.get_sync_runtime_info(PEER_ID).unwrap().is_none());
}

#[tokio::test]
async fn an_encrypted_sync_info_heartbeat_for_another_device_is_not_match() {
    let server = server().await;
    trust(&server.peer_store, "other", &SecureKeyPair::generate());
    let url = server.to.url("sync/heartbeat/syncInfo");
    let sent = server
        .peer
        .post(
            &peer_sync_info(PEER_ID),
            target("other", true),
            &url,
            DEFAULT_TIMEOUT,
        )
        .await;
    assert_eq!(
        request_json::<i32>(sent),
        Err(failure(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID))
    );
}

/// A plain sync-info heartbeat whose body records whether anything read it.
fn unread_heartbeat(target_id: &str, read: &Arc<AtomicBool>) -> axum::http::Request<Body> {
    let read = read.clone();
    let body = futures_util::stream::once(async move {
        read.store(true, Ordering::SeqCst);
        Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; 4 * 1024 * 1024]))
    });
    axum::http::Request::post("/sync/heartbeat/syncInfo")
        .header(header::HOST, "127.0.0.1:13129")
        .header(HEADER_APP_INSTANCE_ID, PEER_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, target_id)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from_stream(body))
        .unwrap()
}

async fn error_code(response: Response) -> i32 {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<FailResponse>(&body)
        .unwrap()
        .error_code
}

/// Kotlin answers an invalid or unencrypted sync-info heartbeat without reading its body;
/// an unauthenticated caller must not make this device buffer anything.
#[tokio::test]
async fn an_invalid_or_plain_sync_info_heartbeat_is_answered_without_reading_it() {
    let server_store = Arc::new(SecureStore::in_memory());
    trust(&server_store, PEER_ID, &SecureKeyPair::generate());
    let fixture = fixture_with(SERVER_ID, server_store.clone(), true);

    let read = Arc::new(AtomicBool::new(false));
    let response = app(&fixture, &server_store)
        .oneshot(unread_heartbeat("other", &read))
        .await
        .unwrap();
    assert_eq!(
        error_code(response).await,
        StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code()
    );
    assert!(!read.load(Ordering::SeqCst));

    let response = app(&fixture, &server_store)
        .oneshot(unread_heartbeat(SERVER_ID, &read))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(!read.load(Ordering::SeqCst));
}

#[tokio::test]
async fn sync_info_has_no_address_with_discovery_off() {
    let server = server_with(false).await;
    let url = server.to.url("sync/syncInfo");
    let sync_info: SyncInfo =
        request_json(server.peer.get(None, &url, DEFAULT_TIMEOUT).await).unwrap();
    assert!(sync_info.endpoint_info.host_info_list.is_empty());
    assert_eq!(sync_info.endpoint_info.port, i32::from(server.port));
}

#[tokio::test]
async fn sync_info_describes_this_device_at_the_dialed_address() {
    let server = server().await;
    let url = server.to.url("sync/syncInfo");
    let sync_info: SyncInfo =
        request_json(server.peer.get(None, &url, DEFAULT_TIMEOUT).await).unwrap();
    assert_eq!(sync_info.app_info.app_instance_id, SERVER_ID);
    assert_eq!(sync_info.endpoint_info.port, i32::from(server.port));
    let hosts: Vec<_> = sync_info
        .endpoint_info
        .host_info_list
        .iter()
        .map(|host| host.host_address.as_str())
        .collect();
    assert_eq!(hosts, [LOCAL_ADDRESS]);
    assert_eq!(
        &sync_info.endpoint_info.platform,
        crate::platform_utils::platform()
    );
}

async fn show_pairing_code(enabled: bool, window: &Arc<PairingAcceptanceWindow>) -> Response {
    let fixture = super::test_support::fixture_with_pairing(
        SERVER_ID,
        Arc::new(SecureStore::in_memory()),
        true,
        enabled,
        window.clone(),
    );
    let request = axum::http::Request::get("/sync/showPairingCode")
        .header(header::HOST, "192.168.1.5:13129")
        .body(Body::empty())
        .unwrap();
    sync_routing(fixture.routing)
        .oneshot(request)
        .await
        .unwrap()
}

fn acceptance_window() -> Arc<PairingAcceptanceWindow> {
    Arc::new(PairingAcceptanceWindow::with_defaults(
        crate::pairing::system_clock(),
    ))
}

#[tokio::test]
async fn show_pairing_code_opens_the_acceptance_window() {
    let window = acceptance_window();
    assert!(!window.is_open());
    let response = show_pairing_code(true, &window).await;
    assert_eq!(response.status(), 200);
    assert!(window.is_open());
}

#[tokio::test]
async fn show_pairing_code_is_refused_when_disabled() {
    let window = acceptance_window();
    let response = show_pairing_code(false, &window).await;
    assert_eq!(
        error_code(response).await,
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code()
    );
    assert!(!window.is_open());
}

#[tokio::test]
async fn show_pairing_code_cannot_unlock_a_locked_window() {
    let window = acceptance_window();
    window.open(WindowOpenSource::Local, DEFAULT_WINDOW_DURATION_MILLIS);
    while !window.is_locked() {
        window.try_begin_proof_attempt().unwrap().record_failure();
    }
    let response = show_pairing_code(true, &window).await;
    assert_eq!(
        error_code(response).await,
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code()
    );
    assert!(window.is_locked());
    assert!(!window.is_open());
}

#[tokio::test]
async fn show_pairing_code_signals_ui_only_when_accepted() {
    let window = acceptance_window();
    let (tx, rx) = tokio::sync::watch::channel(0u64);
    let make_routing = |enabled: bool| {
        let mut fixture = super::test_support::fixture_with_pairing(
            SERVER_ID,
            Arc::new(SecureStore::in_memory()),
            true,
            enabled,
            window.clone(),
        );
        Arc::get_mut(&mut fixture.routing)
            .unwrap()
            .show_pairing_code_tx = Some(tx.clone());
        fixture.routing
    };
    let req = || {
        axum::http::Request::get("/sync/showPairingCode")
            .header(header::HOST, "192.168.1.5:13129")
            .body(Body::empty())
            .unwrap()
    };

    let disabled = sync_routing(make_routing(false))
        .oneshot(req())
        .await
        .unwrap();
    assert_eq!(
        error_code(disabled).await,
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code()
    );
    assert_eq!(*rx.borrow(), 0);

    let accepted = sync_routing(make_routing(true))
        .oneshot(req())
        .await
        .unwrap();
    assert_eq!(accepted.status(), 200);
    assert_eq!(*rx.borrow(), 1);

    while !window.is_locked() {
        window.try_begin_proof_attempt().unwrap().record_failure();
    }
    let locked = sync_routing(make_routing(true))
        .oneshot(req())
        .await
        .unwrap();
    assert_eq!(
        error_code(locked).await,
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code()
    );
    assert_eq!(*rx.borrow(), 1);
}

#[test]
fn request_host_drops_the_port() {
    let host = |value: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static(value));
        request_host(&headers)
    };
    assert_eq!(host("192.168.1.5:13129").as_deref(), Some("192.168.1.5"));
    assert_eq!(host("192.168.1.5").as_deref(), Some("192.168.1.5"));
    assert_eq!(host("[fe80::1]:13129").as_deref(), Some("fe80::1"));
    assert_eq!(request_host(&HeaderMap::new()), None);
}

#[tokio::test]
async fn qr_trust_verifies_signature_and_live_token_and_saves_peer_key() {
    use axum::body::to_bytes;
    use crosspaste_core::dto::secure::PairingRequest;
    use crosspaste_core::net::qr_code;
    use crosspaste_crypto::signature::{sign_pairing_request, verify_pairing_response};

    let secure_store = Arc::new(SecureStore::in_memory());
    let fixture = test_support::fixture("local-id", secure_store.clone());
    fixture.port.send_replace(13129);
    let qr_service = Arc::new(QrTokenService::new(
        fixture.routing.network_interface_service.clone(),
        fixture.routing.sync_info_factory.clone(),
        crate::pairing::system_clock(),
    ));
    let routing = Arc::new(SyncRouting {
        app_info: fixture.routing.app_info.clone(),
        network_interface_service: fixture.routing.network_interface_service.clone(),
        secure_store: fixture.routing.secure_store.clone(),
        sync_info_factory: fixture.routing.sync_info_factory.clone(),
        sync_manager: fixture.routing.sync_manager.clone(),
        control_challenge_store: ControlChallengeStore::default(),
        enable_remote_show_pairing_code: true,
        config_manager: None,
        acceptance_window: fixture.routing.acceptance_window.clone(),
        show_pairing_code_tx: None,
        qr_token_service: Some(qr_service.clone()),
        qr_rate_limiter: None,
        version_coordinator: None,
        pairing_v3_service: None,
        nearby_devices: None,
    });

    let peer_keys = SecureKeyPair::generate();
    let make_request = |token: i32, tamper_sig: bool| {
        let pairing_request = PairingRequest {
            sign_public_key: peer_keys.sign_public_key_bytes(),
            crypt_public_key: peer_keys.crypt_public_key_bytes(),
            token,
            timestamp: crosspaste_core::time::now_epoch_millis(),
        };
        let mut signature = sign_pairing_request(&peer_keys.sign.secret, &pairing_request);
        if tamper_sig {
            signature[0] ^= 0xff;
        }
        let body = serde_json::to_vec(&TrustRequest {
            pairing_request,
            signature,
            client_tls_spki_sha256: None,
            client_tls_spki_signature: None,
        })
        .unwrap();
        axum::http::Request::post("/sync/trust")
            .header(HEADER_APP_INSTANCE_ID, "peer-id")
            .header(header::CONTENT_TYPE, "application/json")
            .header("crosspaste-host", test_support::LOCAL_ADDRESS)
            .body(Body::from(body))
            .unwrap()
    };

    // Inactive QR service rejects any token with TOKEN_INVALID.
    let inactive = sync_routing(routing.clone())
        .oneshot(make_request(123_456, false))
        .await
        .unwrap();
    assert_eq!(
        error_code(inactive).await,
        StandardErrorCode::TOKEN_INVALID.code()
    );

    // Start QR token service and decode the live token from the emitted QR payload.
    let mut qr_rx = qr_service.subscribe();
    qr_service.start(&tokio::runtime::Handle::current());
    let state = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let current = qr_rx.borrow_and_update().clone();
            if current.payload.is_some() {
                return current;
            }
            qr_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("QR payload emitted");
    let (_, live_token) = qr_code::decode(state.payload.as_deref().unwrap()).unwrap();

    // Tampered signature -> SIGN_INVALID.
    let bad_sig = sync_routing(routing.clone())
        .oneshot(make_request(live_token, true))
        .await
        .unwrap();
    assert_eq!(
        error_code(bad_sig).await,
        StandardErrorCode::SIGN_INVALID.code()
    );

    // Wrong token -> TOKEN_INVALID.
    let wrong_token = sync_routing(routing.clone())
        .oneshot(make_request((live_token + 1) % 1_000_000, false))
        .await
        .unwrap();
    assert_eq!(
        error_code(wrong_token).await,
        StandardErrorCode::TOKEN_INVALID.code()
    );

    // Valid request -> 200 OK with verifiable signed TrustResponse and saved peer key.
    let ok = sync_routing(routing.clone())
        .oneshot(make_request(live_token, false))
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let bytes = to_bytes(ok.into_body(), usize::MAX).await.unwrap();
    let resp: TrustResponse = serde_json::from_slice(&bytes).unwrap();
    let local_sign_pub = decode_public_key(&resp.pairing_response.sign_public_key).unwrap();
    assert!(verify_pairing_response(
        &local_sign_pub,
        &resp.pairing_response,
        &resp.signature
    ));
    assert!(secure_store.exist_crypt_public_key("peer-id").unwrap());

    qr_service.stop();
}

#[tokio::test]
async fn qr_trust_enforces_per_source_and_global_rate_limit_before_verification() {
    let secure_store = Arc::new(SecureStore::in_memory());
    let fixture = test_support::fixture("local-id", secure_store.clone());
    let limiter = Arc::new(PairingRateLimiter::new(
        2,
        3,
        60_000,
        crate::pairing::system_clock(),
    ));
    let routing = Arc::new(SyncRouting {
        app_info: fixture.routing.app_info.clone(),
        network_interface_service: fixture.routing.network_interface_service.clone(),
        secure_store: fixture.routing.secure_store.clone(),
        sync_info_factory: fixture.routing.sync_info_factory.clone(),
        sync_manager: fixture.routing.sync_manager.clone(),
        control_challenge_store: ControlChallengeStore::default(),
        enable_remote_show_pairing_code: true,
        config_manager: None,
        acceptance_window: fixture.routing.acceptance_window.clone(),
        show_pairing_code_tx: None,
        qr_token_service: None,
        qr_rate_limiter: Some(limiter),
        version_coordinator: None,
        pairing_v3_service: None,
        nearby_devices: None,
    });

    let make_req = |peer_id: &str, ip: [u8; 4]| {
        let mut req = axum::http::Request::post("/sync/trust")
            .header(HEADER_APP_INSTANCE_ID, peer_id)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((ip, 40000))));
        req
    };

    // First two malformed attempts from peer-a / 192.168.1.10 consume its per-key quota
    // and fail at body decode (TRUST_FAIL).
    for _ in 0..2 {
        let resp = sync_routing(routing.clone())
            .oneshot(make_req("peer-a", [192, 168, 1, 10]))
            .await
            .unwrap();
        assert_eq!(error_code(resp).await, StandardErrorCode::TRUST_FAIL.code());
    }

    // 3rd attempt from the same IP (even rotating peer ID) is rate-limited before decode/verify.
    let per_ip_limited = sync_routing(routing.clone())
        .oneshot(make_req("peer-b", [192, 168, 1, 10]))
        .await
        .unwrap();
    assert_eq!(
        error_code(per_ip_limited).await,
        StandardErrorCode::PAIRING_RATE_LIMITED.code()
    );

    // Spoofing `peer-a` from 192.168.1.10 must NOT exhaust `peer-a`'s quota from its real IP
    // (192.168.1.11); this attempt passes rate limiting and consumes the final global slot.
    let same_peer_different_ip = sync_routing(routing.clone())
        .oneshot(make_req("peer-a", [192, 168, 1, 11]))
        .await
        .unwrap();
    assert_eq!(
        error_code(same_peer_different_ip).await,
        StandardErrorCode::TRUST_FAIL.code()
    );

    // 4th global attempt from yet another IP + peer hits the global cap.
    let global_limited = sync_routing(routing.clone())
        .oneshot(make_req("peer-d", [192, 168, 1, 12]))
        .await
        .unwrap();
    assert_eq!(
        error_code(global_limited).await,
        StandardErrorCode::PAIRING_RATE_LIMITED.code()
    );
}

#[tokio::test]
async fn qr_trust_and_v3_intent_serialize_through_shared_version_coordinator() {
    use crosspaste_core::dto::secure::PairingRequest;
    use crosspaste_core::net::qr_code;
    use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};
    use crosspaste_crypto::signature::sign_pairing_request;

    use crate::net::client_api::pairing_v3::PairingV3ClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::test_support::{Options, service as v3_service};
    use crate::routing::pairing_v3::pairing_v3_routing;

    const LOCAL_ID: &str = "local-coord";
    const PEER_ID: &str = "peer-coord";

    let transport = Arc::new(PairingV3ClientApi::new(Arc::new(PasteClient::new(
        LOCAL_ID.into(),
        Arc::new(SecureStore::in_memory()),
    ))));
    let (pairing_v3, secure_io, key_pair) = v3_service(LOCAL_ID, Options::default(), transport);
    let secure_store = Arc::new(SecureStore::new(key_pair, secure_io));
    let fixture = test_support::fixture(LOCAL_ID, secure_store.clone());
    fixture.port.send_replace(13129);

    let qr_service = Arc::new(QrTokenService::new(
        fixture.routing.network_interface_service.clone(),
        fixture.routing.sync_info_factory.clone(),
        crate::pairing::system_clock(),
    ));
    let mut qr_rx = qr_service.subscribe();
    qr_service.start(&tokio::runtime::Handle::current());
    let state = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let current = qr_rx.borrow_and_update().clone();
            if current.payload.is_some() {
                return current;
            }
            qr_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("QR payload emitted");
    let (_, live_token) = qr_code::decode(state.payload.as_deref().unwrap()).unwrap();

    let coordinator = Arc::new(PairingVersionCoordinator::new());
    let routing = Arc::new(SyncRouting {
        app_info: fixture.routing.app_info.clone(),
        network_interface_service: fixture.routing.network_interface_service.clone(),
        secure_store: fixture.routing.secure_store.clone(),
        sync_info_factory: fixture.routing.sync_info_factory.clone(),
        sync_manager: fixture.routing.sync_manager.clone(),
        control_challenge_store: ControlChallengeStore::default(),
        enable_remote_show_pairing_code: true,
        config_manager: None,
        acceptance_window: pairing_v3.acceptance_window().clone(),
        show_pairing_code_tx: None,
        qr_token_service: Some(qr_service.clone()),
        qr_rate_limiter: None,
        version_coordinator: Some(coordinator.clone()),
        pairing_v3_service: Some(pairing_v3.clone()),
        nearby_devices: None,
    });
    let router =
        sync_routing(routing).merge(pairing_v3_routing(pairing_v3.clone(), coordinator.clone()));

    let peer_keys = Arc::new(SecureKeyPair::generate());
    let mut initiator = PairingV3InitiatorEngine::new(
        PEER_ID.into(),
        peer_keys.clone(),
        Arc::new(Spake2PakeProvider::new()),
    );
    let intent = initiator.create_intent(LOCAL_ID, "Phone").unwrap();
    let intent_body = serde_json::to_vec(&intent).unwrap();

    let pairing_request = PairingRequest {
        sign_public_key: peer_keys.sign_public_key_bytes(),
        crypt_public_key: peer_keys.crypt_public_key_bytes(),
        token: live_token,
        timestamp: crosspaste_core::time::now_epoch_millis(),
    };
    let signature = sign_pairing_request(&peer_keys.sign.secret, &pairing_request);
    let trust_body = serde_json::to_vec(&TrustRequest {
        pairing_request,
        signature,
        client_tls_spki_sha256: None,
        client_tls_spki_signature: None,
    })
    .unwrap();

    let mut intent_req = axum::http::Request::post("/sync/pairing/v3/intent")
        .header(HEADER_APP_INSTANCE_ID, PEER_ID)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(intent_body))
        .unwrap();
    intent_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40001))));

    let mut trust_req = axum::http::Request::post("/sync/trust")
        .header(HEADER_APP_INSTANCE_ID, PEER_ID)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(trust_body))
        .unwrap();
    trust_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40002))));

    // Hold the peer lock briefly, dispatch v3 intent first and QR trust second, then release:
    // FIFO serialization guarantees v3 intent creates the active session before QR trust checks
    // `has_active_session`, so QR trust is refused and never writes a key while v3 is open.
    let held = coordinator.lock_peer(PEER_ID).await;
    let router_v3 = router.clone();
    let router_hb = router.clone();
    let v3_task = tokio::spawn(async move { router_v3.oneshot(intent_req).await.unwrap() });
    tokio::task::yield_now().await;
    let qr_task = tokio::spawn(async move { router.oneshot(trust_req).await.unwrap() });
    tokio::task::yield_now().await;
    drop(held);

    let v3_resp = v3_task.await.unwrap();
    let qr_resp = qr_task.await.unwrap();
    assert_eq!(v3_resp.status(), 200);
    assert_eq!(
        error_code(qr_resp).await,
        StandardErrorCode::PAIRING_VERSION_UNSUPPORTED.code()
    );
    assert!(pairing_v3.has_active_session(PEER_ID));
    assert!(!secure_store.exist_crypt_public_key(PEER_ID).unwrap());

    // A premature heartbeat arriving from the peer while the Pairing v3 session is still
    // active (before commit persists the peer's key) must NOT return DECRYPT_FAIL, which
    // would cause the peer to delete our newly paired key.
    let hb_req = axum::http::Request::get("/sync/heartbeat")
        .header(HEADER_APP_INSTANCE_ID, PEER_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, LOCAL_ID)
        .body(Body::empty())
        .unwrap();
    let hb_resp = router_hb.oneshot(hb_req).await.unwrap();
    assert_eq!(
        error_code(hb_resp).await,
        StandardErrorCode::UNKNOWN_ERROR.code()
    );

    qr_service.stop();
}

#[tokio::test]
async fn rejects_self_heartbeat_show_pairing_code_and_qr_trust() {
    let s = server().await;
    let router = app(&s.fixture, &s.server_store);

    let hb_req = axum::http::Request::get("/sync/heartbeat")
        .header(HEADER_APP_INSTANCE_ID, SERVER_ID)
        .header(HEADER_TARGET_APP_INSTANCE_ID, SERVER_ID)
        .body(Body::empty())
        .unwrap();
    let hb_resp = router.clone().oneshot(hb_req).await.unwrap();
    assert_eq!(hb_resp.status(), 400);
    let hb_body = axum::body::to_bytes(hb_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let hb_fail: FailResponse = serde_json::from_slice(&hb_body).unwrap();
    assert_eq!(
        hb_fail.error_code,
        StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code()
    );

    let show_req = axum::http::Request::get("/sync/showPairingCode")
        .header(HEADER_APP_INSTANCE_ID, SERVER_ID)
        .body(Body::empty())
        .unwrap();
    let show_resp = router.clone().oneshot(show_req).await.unwrap();
    assert_eq!(show_resp.status(), 400);
    let show_body = axum::body::to_bytes(show_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let show_fail: FailResponse = serde_json::from_slice(&show_body).unwrap();
    assert_eq!(
        show_fail.error_code,
        StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID.code()
    );

    let trust_req = axum::http::Request::post("/sync/trust")
        .header(HEADER_APP_INSTANCE_ID, SERVER_ID)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let trust_resp = router.oneshot(trust_req).await.unwrap();
    assert_eq!(trust_resp.status(), 400);
    let trust_body = axum::body::to_bytes(trust_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let trust_fail: FailResponse = serde_json::from_slice(&trust_body).unwrap();
    assert_eq!(trust_fail.error_code, StandardErrorCode::TRUST_FAIL.code());
}

#[tokio::test]
async fn pairing_v3_commit_rejects_same_machine_peer_before_saving_key_but_allows_extension() {
    use crosspaste_core::dto::pairing_v3::{PairingOfferV3, PairingProofResponseV3};
    use crosspaste_core::dto::sync::EndpointInfo;
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};

    use crate::net::client_api::pairing_v3::PairingV3ClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::test_support::{Options, service as v3_service};
    use crate::routing::pairing_v3::pairing_v3_routing_with_sync;

    const LOCAL_ID: &str = "local-v3-acceptor";

    let transport = Arc::new(PairingV3ClientApi::new(Arc::new(PasteClient::new(
        LOCAL_ID.into(),
        Arc::new(SecureStore::in_memory()),
    ))));
    let (pairing_v3, secure_io, key_pair) = v3_service(LOCAL_ID, Options::default(), transport);
    let secure_store = Arc::new(SecureStore::new(key_pair, secure_io));
    let fixture = test_support::fixture(LOCAL_ID, secure_store.clone());
    let local_device_id = fixture.routing.sync_info_factory.device_id();
    fixture.port.send_replace(13129);

    let coordinator = Arc::new(PairingVersionCoordinator::new());
    let routing = Arc::new(SyncRouting {
        app_info: fixture.routing.app_info.clone(),
        network_interface_service: fixture.routing.network_interface_service.clone(),
        secure_store: fixture.routing.secure_store.clone(),
        sync_info_factory: fixture.routing.sync_info_factory.clone(),
        sync_manager: fixture.routing.sync_manager.clone(),
        control_challenge_store: ControlChallengeStore::default(),
        enable_remote_show_pairing_code: true,
        config_manager: None,
        acceptance_window: pairing_v3.acceptance_window().clone(),
        show_pairing_code_tx: None,
        qr_token_service: None,
        qr_rate_limiter: None,
        version_coordinator: Some(coordinator.clone()),
        pairing_v3_service: Some(pairing_v3.clone()),
        nearby_devices: None,
    });
    let router = pairing_v3_routing_with_sync(pairing_v3.clone(), coordinator, Some(routing));

    let run_handshake = |router: Router,
                         pairing_v3: Arc<PairingProtocolV3Service>,
                         peer_id: String,
                         peer_sync_info: SyncInfo| async move {
        let peer_keys = Arc::new(SecureKeyPair::generate());
        let mut initiator = PairingV3InitiatorEngine::new(
            peer_id.clone(),
            peer_keys,
            Arc::new(Spake2PakeProvider::new()),
        );
        let intent = initiator.create_intent(LOCAL_ID, "Peer").unwrap();
        let mut intent_req = axum::http::Request::post("/sync/pairing/v3/intent")
            .header(HEADER_APP_INSTANCE_ID, &peer_id)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&intent).unwrap()))
            .unwrap();
        intent_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41001))));
        let intent_resp = router.clone().oneshot(intent_req).await.unwrap();
        assert_eq!(intent_resp.status(), 200);
        let offer: PairingOfferV3 = serde_json::from_slice(
            &axum::body::to_bytes(intent_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        initiator.accept_offer(offer).unwrap();

        let pin = pairing_v3
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .find(|s| s.peer_app_instance_id == peer_id)
            .and_then(|s| s.pin.clone())
            .expect("acceptor should display a PIN");
        let proof = initiator.build_proof(&pin).unwrap();
        let mut proof_req = axum::http::Request::post("/sync/pairing/v3/proof")
            .header(HEADER_APP_INSTANCE_ID, &peer_id)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&proof).unwrap()))
            .unwrap();
        proof_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41002))));
        let proof_resp = router.clone().oneshot(proof_req).await.unwrap();
        assert_eq!(proof_resp.status(), 200);
        let proof_reply: PairingProofResponseV3 = serde_json::from_slice(
            &axum::body::to_bytes(proof_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(initiator.verify_proof_response(&proof_reply).unwrap());

        let commit = initiator.build_commit().unwrap();
        let encoded_sync_info = sync_info_header::encode(&peer_sync_info).unwrap();
        let mut commit_req = axum::http::Request::post("/sync/pairing/v3/commit")
            .header(HEADER_APP_INSTANCE_ID, &peer_id)
            .header(header::CONTENT_TYPE, "application/json")
            .header(sync_info_header::HEADER, encoded_sync_info)
            .body(Body::from(serde_json::to_vec(&commit).unwrap()))
            .unwrap();
        commit_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41003))));
        router.oneshot(commit_req).await.unwrap()
    };

    let make_sync_info = |peer_id: &str, platform_name: &str| SyncInfo {
        app_info: AppInfo {
            app_instance_id: peer_id.into(),
            app_version: "3.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "user".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: local_device_id.clone(),
            device_name: "MacBook Pro".into(),
            platform: Platform {
                name: platform_name.into(),
                arch: "aarch64".into(),
                bit_mode: 64,
                version: "27.2.1".into(),
            },
            port: 24188,
            host_info_list: Vec::new(),
        },
    };

    // 1. Same-machine desktop instance (different appInstanceId, identical deviceId) is
    //    rejected BEFORE persisting any trusted key and cancels the active session.
    let same_machine_id = "second-desktop-instance";
    let resp = run_handshake(
        router.clone(),
        pairing_v3.clone(),
        same_machine_id.into(),
        make_sync_info(same_machine_id, Platform::MACOS),
    )
    .await;
    assert_eq!(resp.status(), 400);
    assert_eq!(
        error_code(resp).await,
        StandardErrorCode::PAIRING_IDENTITY_INVALID.code()
    );
    assert!(
        !secure_store
            .exist_crypt_public_key(same_machine_id)
            .unwrap()
    );
    assert!(!pairing_v3.has_active_session(same_machine_id));

    // 2. Same-machine browser extension remains exempt and commits successfully.
    let extension_id = "same-machine-extension";
    let ext_resp = run_handshake(
        router,
        pairing_v3,
        extension_id.into(),
        make_sync_info(extension_id, Platform::CHROME_EXTENSION),
    )
    .await;
    assert_eq!(ext_resp.status(), 200);
    assert!(secure_store.exist_crypt_public_key(extension_id).unwrap());
}
