//! Step 6 end-to-end and security tests covering:
//! - Protocol v4 2-Step TLS Bootstrap (`GET /sync/tls/bootstrap/challenge`,
//!   `POST /sync/tls/bootstrap/confirm`) and `SyncResolver` automatic migration:
//!   - Scenario A: sequential upgrade from legacy v3 plaintext (`ws://`) to dual-stack v4 mTLS (`wss://`)
//!   - Scenario B: simultaneous upgrade `TLS_BOOTSTRAP_REQUIRED` (`428`) recovery without deleting
//!     keys, plus concurrent A→B / B→A bootstrap convergence
//!   - Scenario C①: half-upgraded confirm packet-loss recovery (`426` -> idempotent replay)
//!   - Scenario C②: single-side wipe-and-reinstall (`DECRYPT_FAIL` -> `UNVERIFIED`)
//!   - Security: plaintext `426`, missing client cert, tampered `clientSpkiSha256`/`clientMac`/
//!     `serverMac`, replay rejection, anti-overwrite protection, and reverse SPKI uniqueness
//! - Pairing v3 TLS Channel Binding:
//!   - Full v4↔v4 pairing over real dual-stack `PasteServer::with_tls` + `PairingV3ClientApi`
//!     binding both SPKIs in `negotiated_capabilities`, atomically persisting `CryptPublicKey` +
//!     `PeerTransportSecurity(spki, 4)`, and immediately connecting via mTLS + `wss://`
//!   - PIN rotation + `refresh_offer` over session-pinned mTLS
//!   - v4 initiator smooth fallback to legacy v3 plaintext acceptor
//!   - MITM tampering rejection (mismatched `initiatorTlsSpkiSha256`, swapped cert on `proof`,
//!     TLS stripping / mismatched `acceptorTlsSpkiSha256` on `offer`)
//! - QR Pairing TLS Binding:
//!   - `QrTokenService::with_tls_spki_sha256` embeds `tlsCertSpkiSha256` in QR `SyncInfo`
//!   - `/sync/trust` verifies `clientTlsSpkiSha256` + `clientTlsSpkiSignature` against real mTLS
//!     client cert and atomically persists `CryptPublicKey` + `PeerTransportSecurity(spki, 4)`
//!   - Rejects forged signature, mismatched cert, half-specified fields, and plaintext TLS binding,
//!     while preserving legacy v3 plaintext QR trust compatibility

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingQrIntentV3, PairingV3ErrorCode,
};
use crosspaste_core::dto::secure::{PairingRequest, TrustRequest, TrustResponse};
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::dto::tls::{
    TLS_BOOTSTRAP_CHALLENGE_PATH, TLS_BOOTSTRAP_CONFIRM_PATH, TlsBootstrapChallengeResponse,
    TlsBootstrapConfirmRequest, TlsBootstrapConfirmResponse,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::net::qr_code;
use crosspaste_core::net::qr_uri::{QR_URI_VERSION_V1, QrPairingUriV1, encode_qr_secret};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_qr_intent_signature_payload,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, REQUEST_ID_SIZE, Spake2PakeProvider, key_fingerprint,
};
use crosspaste_crypto::signature::{sign_data, sign_pairing_request, verify_pairing_response};
use crosspaste_crypto::tls_bootstrap::{
    TLS_BOOTSTRAP_CHALLENGE_ID_SIZE, TLS_BOOTSTRAP_NONCE_SIZE, TlsBootstrapTranscript,
    compute_client_bootstrap_mac, sign_qr_tls_binding,
};
use crosspaste_crypto::{SecureKeyPair, SpkiSha256, TlsIdentity, random_bytes};
use crosspaste_storage::Database;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, sync_state};
use tokio::sync::watch;

use crate::app_info_factory::create_app_info;
use crate::config::{AppConfig, PasteSyncConfig};
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::net::HostAndPort;
use crate::net::client_api::pairing_v3::{
    BoxFuture, PairingIntentResponse, PairingV3ClientApi, PairingV3Transport,
};
use crate::net::client_api::sync::SyncClientApi;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::network_interface::{
    DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
};
use crate::net::paste_client::{
    DEFAULT_TIMEOUT, HEADER_APP_INSTANCE_ID, HEADER_TARGET_APP_INSTANCE_ID, PasteClient,
};
use crate::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::net::telnet_helper::{FAST_TIMEOUT, SLOW_TIMEOUT, TelnetHelper, TelnetProbeOutcome};
use crate::net::ws::{WsClientConnector, WsSessionManager};
use crate::pairing::acceptance_window::{PairingAcceptanceWindow, WindowOpenSource};
use crate::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
    PairingV3Timings,
};
use crate::pairing::qr_token_service::QrTokenService;
use crate::pairing::rate_limiter::{DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS, PairingRateLimiter};
use crate::pairing::receipt_cache::PairingReceiptCache;
use crate::pairing::session_store::PairingSessionStore;
use crate::pairing::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crate::routing::paste::PasteRouting;
use crate::routing::pull::PullRouting;
use crate::routing::sync::SyncRouting;
use crate::secure::SecureStore;
use crate::server::{PasteServer, server_module};
use crate::sync::paste_sync_service::PasteSyncService;
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::sync_device_manager::SyncDeviceManager;
use crate::sync::sync_event::{ResolveCallback, SyncEvent};
use crate::sync::sync_manager::SyncManager;
use crate::sync::sync_polling_manager::SyncPollingManager;
use crate::sync::sync_resolver::SyncResolver;
use crate::sync::test_support::{LOOPBACK, wait_until};

fn pinned_spki(store: &SecureStore, peer: &str) -> Option<SpkiSha256> {
    store
        .get_peer_transport_security(peer)
        .unwrap()
        .and_then(|entry| entry.pinned_spki_sha256)
}

/// Full peer node with real `PasteServer` (TLS or legacy plaintext), `SyncResolver`,
/// `PairingProtocolV3Service`, `QrTokenService`, and `WsSessionManager`.
struct Step6Peer {
    id: String,
    app_info: AppInfo,
    secure_store: Arc<SecureStore>,
    paste_client: Arc<PasteClient>,
    sync_client_api: Arc<SyncClientApi>,
    telnet_helper: Arc<TelnetHelper>,
    pairing_service: Arc<PairingProtocolV3Service>,
    qr_token_service: Arc<QrTokenService>,
    sync_runtime_dao: Arc<SqlSyncRuntimeInfoDao>,
    sync_resolver: Arc<SyncResolver>,
    sync_manager: Arc<SyncManager>,
    ws_connector: WsClientConnector,
    ws_sessions: Arc<WsSessionManager>,
    server: Option<PasteServer>,
    port: u16,
    _temp_dir: tempfile::TempDir,
}

impl Step6Peer {
    async fn start(id: &str, enable_tls: bool) -> Self {
        let key_pair = Arc::new(SecureKeyPair::generate());
        let tls_identity = Arc::new(TlsIdentity::generate());
        Self::start_with_identity(id, enable_tls, key_pair, tls_identity, None).await
    }

    async fn start_with_identity(
        id: &str,
        enable_tls: bool,
        key_pair: Arc<SecureKeyPair>,
        tls_identity: Arc<TlsIdentity>,
        existing_db: Option<Arc<Database>>,
    ) -> Self {
        Self::start_with_options(
            id,
            enable_tls,
            enable_tls,
            key_pair,
            tls_identity,
            existing_db,
            None,
        )
        .await
        .expect("Step6Peer::start_with_identity must bind")
    }

    async fn start_with_options(
        id: &str,
        enable_tls: bool,
        advertise_v4: bool,
        key_pair: Arc<SecureKeyPair>,
        tls_identity: Arc<TlsIdentity>,
        existing_db: Option<Arc<Database>>,
        bind_addr: Option<std::net::SocketAddr>,
    ) -> std::io::Result<Self> {
        Self::start_with_router_options(
            id,
            enable_tls,
            advertise_v4,
            key_pair,
            tls_identity,
            existing_db,
            bind_addr,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_with_router_options(
        id: &str,
        enable_tls: bool,
        advertise_v4: bool,
        key_pair: Arc<SecureKeyPair>,
        tls_identity: Arc<TlsIdentity>,
        existing_db: Option<Arc<Database>>,
        bind_addr: Option<std::net::SocketAddr>,
        fail_first_heartbeat: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> std::io::Result<Self> {
        let temp_dir = tempfile::tempdir().unwrap();
        let db = existing_db.unwrap_or_else(|| Arc::new(Database::open_in_memory().unwrap()));
        let secure_io = Arc::new(SqlSecureDao::new(db.clone()));
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            key_pair,
            tls_identity,
            secure_io,
        ));

        let mut app_info = create_app_info(id.to_owned());
        if !advertise_v4 {
            app_info.max_transport_version = None;
        }

        let (port_tx, port_rx) = watch::channel(0u16);
        let interfaces = vec![NetworkInterfaceInfo {
            name: "lo-step6".into(),
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            is_likely_virtual: false,
            kind: Default::default(),
        }];
        let network_interface_service = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(move || interfaces.clone()),
        ));
        let endpoint_info_factory =
            EndpointInfoFactory::new(port_rx, crate::platform_utils::platform().clone())
                .with_device_id(format!("dev-{id}"));
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            endpoint_info_factory,
        ));

        let paste_client = Arc::new(PasteClient::new(id.to_owned(), secure_store.clone()));
        let sync_client_api = Arc::new(SyncClientApi::new(paste_client.clone()));
        let pairing_transport = Arc::new(PairingV3ClientApi::new(paste_client.clone()));

        let clock = system_clock();
        let acceptance_window = Arc::new(PairingAcceptanceWindow::new(
            MAX_ACCEPTOR_PROOF_FAILURES,
            clock.clone(),
        ));
        acceptance_window.open(WindowOpenSource::Local, 60_000);
        let sign_key_fp =
            key_fingerprint::sha256(&secure_store.secure_key_pair().sign_public_key_bytes());
        let qr_token_service = {
            let svc = QrTokenService::new(
                network_interface_service.clone(),
                sync_info_factory.clone(),
                clock.clone(),
            )
            .with_sign_key_fingerprint(sign_key_fp);
            let svc = if enable_tls {
                svc.with_tls_spki_sha256(*secure_store.tls_identity().spki_sha256())
            } else {
                svc
            };
            Arc::new(svc)
        };
        let pairing_service = Arc::new(
            PairingProtocolV3Service::new(
                app_info.clone(),
                pairing_transport,
                Arc::new(Spake2PakeProvider::new()),
                Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
                Arc::new(PairingRateLimiter::new(
                    10,
                    DEFAULT_MAX_GLOBAL,
                    DEFAULT_WINDOW_MILLIS,
                    clock.clone(),
                )),
                secure_store.clone(),
                Arc::new(PairingSessionStore::with_defaults(clock.clone())),
                acceptance_window.clone(),
                Arc::new(|| true),
                PairingV3Timings::default(),
                clock,
            )
            .with_qr_token_service(qr_token_service.clone()),
        );

        let sync_runtime_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            paths.clone(),
        ));
        let ws_sessions = Arc::new(WsSessionManager::default());
        let app_config = AppConfig::default();
        let (paste_sync, _rx) = PasteSyncService::new(
            id.to_owned(),
            paste_dao.clone(),
            sync_runtime_dao.clone(),
            paste_client.clone(),
            ws_sessions.clone(),
            &app_config,
        );
        let paste_sync = Arc::new(paste_sync);
        let ws_connector =
            WsClientConnector::new(app_info.clone(), secure_store.clone(), ws_sessions.clone())
                .with_paste_sync(paste_sync.clone());

        let telnet_helper = Arc::new(TelnetHelper::new(
            network_interface_service.clone(),
            paste_client.clone(),
            sync_info_factory.clone(),
        ));
        let sync_device_manager = Arc::new(SyncDeviceManager::new(
            paste_dao.clone(),
            secure_store.clone(),
            sync_client_api.clone(),
            sync_runtime_dao.clone(),
            ws_sessions.clone(),
        ));
        let sync_resolver = Arc::new(
            SyncResolver::new(
                network_interface_service.clone(),
                secure_store.clone(),
                sync_client_api.clone(),
                sync_device_manager,
                sync_info_factory.clone(),
                sync_runtime_dao.clone(),
                telnet_helper.clone(),
                ws_connector.clone(),
            )
            .with_ws_fallback_grace(Duration::from_millis(50))
            .with_pairing_v3(pairing_service.clone()),
        );
        let sync_manager = Arc::new(SyncManager::new(
            sync_resolver.clone(),
            sync_runtime_dao.clone(),
        ));

        let sync_routing = Arc::new(SyncRouting {
            app_info: app_info.clone(),
            network_interface_service,
            secure_store: secure_store.clone(),
            sync_info_factory,
            sync_manager: sync_manager.clone(),
            control_challenge_store: Default::default(),
            enable_remote_show_pairing_code: true,
            config_manager: None,
            acceptance_window,
            show_pairing_code_tx: None,
            qr_token_service: Some(qr_token_service.clone()),
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: Some(pairing_service.clone()),
            nearby_devices: None,
        });
        let pull = Arc::new(PullRouting::new(
            id.to_owned(),
            paste_dao.clone(),
            sync_manager.clone(),
            PasteSyncConfig::default(),
        ));
        let paste = Arc::new(
            PasteRouting::new(
                id.to_owned(),
                sync_manager.clone(),
                paste_dao,
                8,
                Arc::new(PushSessionManager::new(
                    Arc::new(SqlPasteDao::new(
                        app_info.clone(),
                        db.clone(),
                        paths.clone(),
                    )),
                    paths,
                    secure_store.secure_key_pair().clone(),
                    &app_config,
                )),
            )
            .with_paste_sync(paste_sync),
        );

        let router = server_module(
            pairing_service.clone(),
            secure_store.clone(),
            sync_routing,
            pull,
            paste,
            ws_connector.clone(),
        );
        let router = if let Some(fail_flag) = fail_first_heartbeat {
            router.layer(axum::middleware::from_fn(
                move |req: axum::extract::Request, next: axum::middleware::Next| {
                    let fail_flag = fail_flag.clone();
                    async move {
                        if req.uri().path().starts_with("/sync/heartbeat")
                            && fail_flag.swap(false, std::sync::atomic::Ordering::SeqCst)
                        {
                            return axum::response::IntoResponse::into_response(
                                reqwest::StatusCode::SERVICE_UNAVAILABLE,
                            );
                        }
                        next.run(req).await
                    }
                },
            ))
        } else {
            router
        };
        let server = PasteServer::new(0, router, port_tx);
        let server = if enable_tls {
            server.with_tls(secure_store.clone()).unwrap()
        } else {
            server
        };
        let port = match bind_addr {
            Some(addr) => server.start_on(addr).await?,
            None => server.start().await?,
        };

        Ok(Self {
            id: id.to_owned(),
            app_info,
            secure_store,
            paste_client,
            sync_client_api,
            telnet_helper,
            pairing_service,
            qr_token_service,
            sync_runtime_dao,
            sync_resolver,
            sync_manager,
            ws_connector,
            ws_sessions,
            server: Some(server),
            port,
            _temp_dir: temp_dir,
        })
    }

    fn endpoint(&self) -> HostAndPort {
        HostAndPort::new(LOOPBACK, self.port)
    }

    fn spki(&self) -> SpkiSha256 {
        *self.secure_store.tls_identity().spki_sha256()
    }

    fn displayed_pin_for(&self, peer_id: &str) -> Option<(String, i64)> {
        self.pairing_service
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .find(|card| card.peer_app_instance_id == peer_id && !card.state.is_terminal())
            .and_then(|card| card.pin.clone().map(|pin| (pin, card.token_generation)))
    }

    fn sync_info_for_peer(&self) -> SyncInfo {
        SyncInfo {
            app_info: self.app_info.clone(),
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{}", self.id),
                device_name: self.id.clone(),
                host_info_list: vec![HostInfo {
                    network_prefix_length: 8,
                    host_address: LOOPBACK.into(),
                    last_seen: 1,
                }],
                port: i32::from(self.port),
                platform: Platform {
                    name: Platform::MACOS.to_owned(),
                    arch: "aarch64".to_owned(),
                    bit_mode: 64,
                    version: "15.0".to_owned(),
                },
            },
        }
    }

    /// Saves a legacy v3 pairing key (`CryptPublicKey` only, no TLS pin, `min_transport_version = 3`)
    /// and inserts a runtime row pointing to `peer`.
    fn pair_v3_with(&self, peer: &Step6Peer) {
        self.secure_store
            .save_crypt_public_key(
                &peer.id,
                &peer.secure_store.secure_key_pair().crypt_public_key_bytes(),
            )
            .unwrap();
        self.sync_runtime_dao
            .insert_or_update_sync_info(&peer.sync_info_for_peer(), None)
            .unwrap();
    }

    async fn resolve_peer(&self, peer_id: &str, force: bool) -> i32 {
        let info = self
            .sync_runtime_dao
            .get_sync_runtime_info(peer_id)
            .unwrap()
            .expect("peer runtime info must exist");
        let polling = Arc::new(SyncPollingManager::new());
        let (version_tx, _version_rx) = watch::channel(VersionRelation::EqualTo);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let callback = ResolveCallback::new(Arc::new(version_tx), Some(polling), Some(tx));
        let event = if force {
            SyncEvent::ForceResolve {
                sync_runtime_info: info,
                callback,
            }
        } else {
            SyncEvent::Resolve {
                sync_runtime_info: info,
                callback,
            }
        };
        self.sync_resolver.emit_event(event).await;
        rx.await.unwrap()
    }

    async fn stop(mut self) {
        self.qr_token_service.stop();
        self.sync_manager.stop();
        self.ws_sessions.stop().await;
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }
}

fn pair_v3_mutually(a: &Step6Peer, b: &Step6Peer) {
    a.pair_v3_with(b);
    b.pair_v3_with(a);
}

#[tokio::test]
async fn scenario_a_sequential_upgrade_from_v3_plaintext_to_v4_mtls_and_wss() {
    // Peer A is already v4; Peer B starts as a legacy v3 plaintext-only server.
    // Give A a lexicographically larger ID so A is the preferred WS initiator.
    let peer_a = Step6Peer::start("peer-z-v4", true).await;
    let peer_b_key = Arc::new(SecureKeyPair::generate());
    let peer_b_tls = Arc::new(TlsIdentity::generate());
    let peer_b_db = Arc::new(Database::open_in_memory().unwrap());
    let peer_b_v3 = Step6Peer::start_with_identity(
        "peer-a-upgrading",
        false,
        peer_b_key.clone(),
        peer_b_tls.clone(),
        Some(peer_b_db.clone()),
    )
    .await;

    pair_v3_mutually(&peer_a, &peer_b_v3);

    // Phase 1: A resolves legacy v3 peer B -> connects over plaintext HTTP + ws:// without deleting key.
    let state_v3 = peer_a.resolve_peer(&peer_b_v3.id, false).await;
    assert_eq!(state_v3, sync_state::CONNECTED);
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(&peer_b_v3.id)
            .unwrap()
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(&peer_b_v3.id)
            .unwrap(),
        3
    );
    assert_eq!(pinned_spki(&peer_a.secure_store, &peer_b_v3.id), None);
    wait_until(|| peer_a.ws_sessions.is_session_tls(&peer_b_v3.id) == Some(false)).await;

    // Phase 2: Peer B upgrades in place to dual-stack v4 (same identity + same DB with A's v3 key).
    let b_id = peer_b_v3.id.clone();
    peer_b_v3.stop().await;
    wait_until(|| !peer_a.ws_sessions.is_connected(&b_id)).await;

    let peer_b_v4 =
        Step6Peer::start_with_identity(&b_id, true, peer_b_key, peer_b_tls, Some(peer_b_db)).await;
    // Update B's new listening port in A's runtime info (as mDNS / reconnect discovery would).
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_v4.sync_info_for_peer(), None)
        .unwrap();

    // ForceResolve discovers v4 via telnet, runs 2-Step Bootstrap automatically, pins both sides
    // at min_transport_version = 4, heartbeats over mTLS, and establishes wss://.
    let state_v4 = peer_a.resolve_peer(&peer_b_v4.id, true).await;
    assert_eq!(state_v4, sync_state::CONNECTED);
    assert_eq!(
        pinned_spki(&peer_a.secure_store, &peer_b_v4.id),
        Some(peer_b_v4.spki())
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(&peer_b_v4.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&peer_b_v4.secure_store, &peer_a.id),
        Some(peer_a.spki())
    );
    assert_eq!(
        peer_b_v4
            .secure_store
            .peer_min_transport_version(&peer_a.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    wait_until(|| {
        peer_a.ws_sessions.is_session_tls(&peer_b_v4.id) == Some(true)
            && peer_b_v4.ws_sessions.is_session_tls(&peer_a.id) == Some(true)
    })
    .await;

    peer_a.stop().await;
    peer_b_v4.stop().await;
}

#[tokio::test]
async fn scenario_b_simultaneous_upgrade_tls_bootstrap_required_recovery_and_concurrent_race() {
    // Subcase B1: A already pinned B (v4), while B still has min_transport_version = 3 for A.
    let peer_a = Step6Peer::start("peer-z-b1", true).await;
    let peer_b = Step6Peer::start("peer-a-b1", true).await;
    pair_v3_mutually(&peer_a, &peer_b);

    // Pre-pin B on A, and set A's cached connect address so `authenticate` sends an mTLS heartbeat
    // directly to B (bypassing proactive bootstrap since A is already at v4).
    peer_a
        .secure_store
        .save_peer_tls_pin(&peer_b.id, &peer_b.spki(), MAX_TRANSPORT_VERSION)
        .unwrap();
    let mut b_runtime = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(&peer_b.id)
        .unwrap()
        .unwrap();
    b_runtime.connect_state = sync_state::CONNECTING;
    b_runtime.connect_host_address = Some(LOOPBACK.into());
    b_runtime.connect_network_prefix_length = Some(8);
    peer_a
        .sync_runtime_dao
        .update_connect_info(&b_runtime)
        .unwrap();

    // B returns 428 TLS_BOOTSTRAP_REQUIRED -> A MUST NOT delete keys or go UNVERIFIED;
    // A runs idempotent Bootstrap so B pins A, then retries mTLS heartbeat -> CONNECTED + wss://.
    let final_state = peer_a.resolve_peer(&peer_b.id, false).await;
    assert_eq!(final_state, sync_state::CONNECTED);
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(&peer_b.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&peer_b.secure_store, &peer_a.id),
        Some(peer_a.spki())
    );
    assert_eq!(
        peer_b
            .secure_store
            .peer_min_transport_version(&peer_a.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    wait_until(|| peer_a.ws_sessions.is_session_tls(&peer_b.id) == Some(true)).await;

    peer_a.stop().await;
    peer_b.stop().await;

    // Subcase B2: Simultaneous A->B and B->A bootstrap race converges cleanly on both sides.
    let race_a = Step6Peer::start("peer-race-a", true).await;
    let race_b = Step6Peer::start("peer-race-b", true).await;
    pair_v3_mutually(&race_a, &race_b);

    let ep_a = race_a.endpoint();
    let ep_b = race_b.endpoint();
    let (res_ab, res_ba) = tokio::join!(
        race_a.sync_client_api.bootstrap_tls_pin(&race_b.id, &ep_b),
        race_b.sync_client_api.bootstrap_tls_pin(&race_a.id, &ep_a),
    );
    assert_eq!(res_ab.unwrap(), race_b.spki());
    assert_eq!(res_ba.unwrap(), race_a.spki());
    assert_eq!(
        race_a
            .secure_store
            .peer_min_transport_version(&race_b.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        race_b
            .secure_store
            .peer_min_transport_version(&race_a.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    // Both directions now pass mTLS heartbeat cleanly.
    assert_eq!(
        race_a
            .sync_client_api
            .heartbeat(None, &race_b.id, &race_b.endpoint())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );
    assert_eq!(
        race_b
            .sync_client_api
            .heartbeat(None, &race_a.id, &race_a.endpoint())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );

    race_a.stop().await;
    race_b.stop().await;
}

#[tokio::test]
async fn scenario_c1_half_upgraded_confirm_packet_loss_recovers_via_idempotent_replay() {
    let client = Step6Peer::start("peer-c1-client", true).await;
    let server = Step6Peer::start("peer-c1-server", true).await;
    pair_v3_mutually(&client, &server);

    // Server already persisted client's pin during confirm, while confirm response was lost so
    // client still has min_transport_version = 3 and a cached endpoint pointing to server.
    server
        .secure_store
        .save_peer_tls_pin(&client.id, &client.spki(), MAX_TRANSPORT_VERSION)
        .unwrap();
    let mut server_runtime = client
        .sync_runtime_dao
        .get_sync_runtime_info(&server.id)
        .unwrap()
        .unwrap();
    server_runtime.connect_state = sync_state::CONNECTING;
    server_runtime.connect_host_address = Some(LOOPBACK.into());
    server_runtime.connect_network_prefix_length = Some(8);
    client
        .sync_runtime_dao
        .update_connect_info(&server_runtime)
        .unwrap();

    // Client's plaintext heartbeat hits server -> 426 Upgrade Required -> client runs idempotent
    // 2-Step Bootstrap -> server allows same-cert replay -> client converges to v4 + CONNECTED.
    let state = client.resolve_peer(&server.id, false).await;
    assert_eq!(state, sync_state::CONNECTED);
    assert_eq!(
        pinned_spki(&client.secure_store, &server.id),
        Some(server.spki())
    );
    assert_eq!(
        client
            .secure_store
            .peer_min_transport_version(&server.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    client.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn scenario_c2_single_side_wipe_reinstall_bootstrap_decrypt_fail_transitions_to_unverified() {
    let client = Step6Peer::start("peer-c2-client", true).await;
    let wiped_server = Step6Peer::start("peer-c2-wiped", true).await;

    // Client still has a stale CryptPublicKey for wiped_server, while wiped_server has NO key for client.
    client.pair_v3_with(&wiped_server);

    // Resolve discovers v4 via telnet -> runs Bootstrap -> server returns DECRYPT_FAIL ->
    // client deletes stale pairing key and transitions cleanly to UNVERIFIED.
    let state = client.resolve_peer(&wiped_server.id, false).await;
    assert_eq!(state, sync_state::UNVERIFIED);
    assert!(
        !client
            .secure_store
            .exist_crypt_public_key(&wiped_server.id)
            .unwrap()
    );
    assert_eq!(pinned_spki(&client.secure_store, &wiped_server.id), None);

    client.stop().await;
    wiped_server.stop().await;
}

#[tokio::test]
async fn bootstrap_security_rejects_plaintext_tampering_overwrite_and_cross_peer_cert() {
    let server = Step6Peer::start("sec-server", true).await;
    let peer_a = Step6Peer::start("sec-peer-a", true).await;
    let peer_c = Step6Peer::start("sec-peer-c", true).await;
    pair_v3_mutually(&peer_a, &server);
    pair_v3_mutually(&peer_c, &server);

    // 1. Plaintext GET /challenge and POST /confirm MUST be rejected with 426 Upgrade Required.
    let plain_http = reqwest::Client::new();
    let plain_challenge = plain_http
        .get(
            server
                .endpoint()
                .url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/')),
        )
        .header(HEADER_APP_INSTANCE_ID, &peer_a.id)
        .header(HEADER_TARGET_APP_INSTANCE_ID, &server.id)
        .send()
        .await
        .unwrap();
    assert_eq!(
        plain_challenge.status(),
        reqwest::StatusCode::UPGRADE_REQUIRED
    );

    let plain_confirm = plain_http
        .post(
            server
                .endpoint()
                .url(TLS_BOOTSTRAP_CONFIRM_PATH.trim_start_matches('/')),
        )
        .header(HEADER_APP_INSTANCE_ID, &peer_a.id)
        .header(HEADER_TARGET_APP_INSTANCE_ID, &server.id)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        plain_confirm.status(),
        reqwest::StatusCode::UPGRADE_REQUIRED
    );

    // 2. TLS without a client certificate is rejected with 401 UNTRUSTED_IDENTITY.
    let no_cert_client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let no_cert_resp = no_cert_client
        .get(
            server
                .endpoint()
                .https_url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/')),
        )
        .header(HEADER_APP_INSTANCE_ID, &peer_a.id)
        .header(HEADER_TARGET_APP_INSTANCE_ID, &server.id)
        .send()
        .await
        .unwrap();
    assert_eq!(no_cert_resp.status(), reqwest::StatusCode::UNAUTHORIZED);
    let fail: FailResponse = no_cert_resp.json().await.unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );

    // 3. Mismatched `clientSpkiSha256` on confirm is rejected and does not persist pin.
    let challenge_url = server
        .endpoint()
        .https_url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/'));
    let confirm_url = server
        .endpoint()
        .https_url(TLS_BOOTSTRAP_CONFIRM_PATH.trim_start_matches('/'));
    let (resp, observed_server_spki) = peer_a
        .paste_client
        .get_recording_mtls(&server.id, &challenge_url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    let challenge: TlsBootstrapChallengeResponse = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(observed_server_spki, server.spki());

    let processor_a = peer_a
        .secure_store
        .get_message_processor(&server.id)
        .unwrap();
    let client_nonce = random_bytes(TLS_BOOTSTRAP_NONCE_SIZE);
    let wrong_spki = [0xABu8; 32];
    let bad_spki_req = TlsBootstrapConfirmRequest {
        challenge_id: challenge.challenge_id.clone(),
        client_nonce: client_nonce.clone(),
        client_spki_sha256: wrong_spki.to_vec(),
        client_mac: vec![0x11u8; 32],
    };
    let bad_spki_resp = peer_a
        .paste_client
        .post_session_pinned_mtls(
            &bad_spki_req,
            observed_server_spki,
            Some(&server.id),
            reqwest::header::HeaderMap::new(),
            &confirm_url,
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(bad_spki_resp.status, reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(pinned_spki(&server.secure_store, &peer_a.id), None);

    // 4. Tampered `clientMac` is rejected and consumes the challenge (replay also rejected).
    let (resp2, _) = peer_a
        .paste_client
        .get_recording_mtls(&server.id, &challenge_url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    let challenge2: TlsBootstrapChallengeResponse = serde_json::from_slice(&resp2.body).unwrap();
    let transcript = TlsBootstrapTranscript {
        initiator_app_instance_id: &peer_a.id,
        responder_app_instance_id: &server.id,
        client_spki_sha256: &peer_a.spki(),
        server_spki_sha256: &server.spki(),
        challenge_id: &challenge2.challenge_id,
        client_nonce: &client_nonce,
        server_nonce: &challenge2.server_nonce,
    };
    let mut tampered_mac = compute_client_bootstrap_mac(&processor_a, &transcript).to_vec();
    tampered_mac[0] ^= 0xFF;
    let bad_mac_req = TlsBootstrapConfirmRequest {
        challenge_id: challenge2.challenge_id.clone(),
        client_nonce: client_nonce.clone(),
        client_spki_sha256: peer_a.spki().to_vec(),
        client_mac: tampered_mac,
    };
    let bad_mac_resp = peer_a
        .paste_client
        .post_session_pinned_mtls(
            &bad_mac_req,
            observed_server_spki,
            Some(&server.id),
            reqwest::header::HeaderMap::new(),
            &confirm_url,
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(bad_mac_resp.status, reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(pinned_spki(&server.secure_store, &peer_a.id), None);

    // Replaying the same challenge_id with a VALID MAC now fails because the challenge was consumed.
    let valid_mac = compute_client_bootstrap_mac(&processor_a, &transcript).to_vec();
    let replay_req = TlsBootstrapConfirmRequest {
        challenge_id: challenge2.challenge_id,
        client_nonce,
        client_spki_sha256: peer_a.spki().to_vec(),
        client_mac: valid_mac,
    };
    let replay_resp = peer_a
        .paste_client
        .post_session_pinned_mtls(
            &replay_req,
            observed_server_spki,
            Some(&server.id),
            reqwest::header::HeaderMap::new(),
            &confirm_url,
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(replay_resp.status, reqwest::StatusCode::UNAUTHORIZED);

    // 5. Genuine bootstrap succeeds and pins peer_a's SPKI on server.
    assert_eq!(
        peer_a
            .sync_client_api
            .bootstrap_tls_pin(&server.id, &server.endpoint())
            .await
            .unwrap(),
        server.spki()
    );
    assert_eq!(
        pinned_spki(&server.secure_store, &peer_a.id),
        Some(peer_a.spki())
    );

    // 6. Anti-overwrite: a fresh TLS identity claiming to be peer_a is rejected at challenge stage.
    let spoofed_a_store = Arc::new(SecureStore::with_tls_identity(
        peer_a.secure_store.secure_key_pair().clone(),
        Arc::new(TlsIdentity::generate()),
        Arc::new(SqlSecureDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        ))),
    ));
    spoofed_a_store
        .save_crypt_public_key(
            &server.id,
            &server
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    let spoofed_a_api = SyncClientApi::new(Arc::new(PasteClient::new(
        peer_a.id.clone(),
        spoofed_a_store,
    )));
    let overwrite_err = spoofed_a_api
        .bootstrap_tls_pin(&server.id, &server.endpoint())
        .await
        .unwrap_err();
    match overwrite_err {
        ClientApiError::Failure(fail) => {
            assert_eq!(
                fail.error_code,
                StandardErrorCode::UNTRUSTED_IDENTITY.code()
            );
        }
        other => panic!("expected UNTRUSTED_IDENTITY for overwrite attempt, got {other:?}"),
    }
    assert_eq!(
        pinned_spki(&server.secure_store, &peer_a.id),
        Some(peer_a.spki())
    );

    // 7. Reverse SPKI uniqueness: peer_c presenting peer_a's already-pinned TLS identity is rejected.
    let hijacker_c_store = Arc::new(SecureStore::with_tls_identity(
        peer_c.secure_store.secure_key_pair().clone(),
        peer_a.secure_store.tls_identity().clone(),
        Arc::new(SqlSecureDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        ))),
    ));
    hijacker_c_store
        .save_crypt_public_key(
            &server.id,
            &server
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    let hijacker_c_api = SyncClientApi::new(Arc::new(PasteClient::new(
        peer_c.id.clone(),
        hijacker_c_store,
    )));
    let hijack_err = hijacker_c_api
        .bootstrap_tls_pin(&server.id, &server.endpoint())
        .await
        .unwrap_err();
    match hijack_err {
        ClientApiError::Failure(fail) => {
            assert_eq!(
                fail.error_code,
                StandardErrorCode::UNTRUSTED_IDENTITY.code()
            );
        }
        other => panic!("expected UNTRUSTED_IDENTITY for cross-peer SPKI hijack, got {other:?}"),
    }
    assert_eq!(pinned_spki(&server.secure_store, &peer_c.id), None);

    // 8. Rogue server returning tampered `serverMac` is rejected by client and never pinned.
    let rogue_store = Arc::new(SecureStore::in_memory());
    let rogue_router = Router::new()
        .route(
            TLS_BOOTSTRAP_CHALLENGE_PATH,
            get(|| async {
                axum::Json(TlsBootstrapChallengeResponse {
                    challenge_id: random_bytes(TLS_BOOTSTRAP_CHALLENGE_ID_SIZE),
                    server_nonce: random_bytes(TLS_BOOTSTRAP_NONCE_SIZE),
                })
            }),
        )
        .route(
            TLS_BOOTSTRAP_CONFIRM_PATH,
            post(|| async {
                axum::Json(TlsBootstrapConfirmResponse {
                    server_mac: vec![0xEEu8; 32],
                })
            }),
        );
    let (rogue_port_tx, _rogue_port_rx) = watch::channel(0u16);
    let rogue_server = PasteServer::new(0, rogue_router, rogue_port_tx)
        .with_tls(rogue_store.clone())
        .unwrap();
    let rogue_port = rogue_server.start().await.unwrap();
    let rogue_id = "rogue-server";
    peer_c
        .secure_store
        .save_crypt_public_key(
            rogue_id,
            &rogue_store.secure_key_pair().crypt_public_key_bytes(),
        )
        .unwrap();
    let rogue_err = peer_c
        .sync_client_api
        .bootstrap_tls_pin(rogue_id, &HostAndPort::new(LOOPBACK, rogue_port))
        .await
        .unwrap_err();
    match rogue_err {
        ClientApiError::Failure(fail) => {
            assert_eq!(
                fail.error_code,
                StandardErrorCode::UNTRUSTED_IDENTITY.code()
            );
        }
        other => panic!("expected UNTRUSTED_IDENTITY for invalid serverMac, got {other:?}"),
    }
    assert_eq!(pinned_spki(&peer_c.secure_store, rogue_id), None);
    assert_eq!(
        peer_c
            .secure_store
            .peer_min_transport_version(rogue_id)
            .unwrap(),
        3
    );

    rogue_server.stop().await;
    peer_a.stop().await;
    peer_c.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn pairing_v3_v4_to_v4_binds_both_spkis_atomically_persists_pins_and_connects_mtls_wss() {
    let initiator = Step6Peer::start("pair-z-init", true).await;
    let acceptor = Step6Peer::start("pair-a-acc", true).await;

    // Neither side has keys or pins yet.
    assert!(
        !initiator
            .secure_store
            .exist_crypt_public_key(&acceptor.id)
            .unwrap()
    );
    assert!(
        !acceptor
            .secure_store
            .exist_crypt_public_key(&initiator.id)
            .unwrap()
    );

    let session_id = match initiator
        .pairing_service
        .start_pairing(&acceptor.id, &acceptor.id, &acceptor.endpoint())
        .await
    {
        PairingV3StartResult::Started { session_id, .. } => session_id,
        other => panic!("expected Started, got {other:?}"),
    };

    let (pin, _) = acceptor
        .displayed_pin_for(&initiator.id)
        .expect("acceptor must display a pairing PIN");
    let submitted = initiator
        .pairing_service
        .submit_pin(&session_id, &pin, &acceptor.endpoint())
        .await;
    assert!(
        matches!(submitted, PairingV3PinResult::Paired { .. }),
        "got {submitted:?}"
    );

    // Both sides atomically persisted CryptPublicKey AND PeerTransportSecurity(spki, 4).
    assert!(
        initiator
            .secure_store
            .exist_crypt_public_key(&acceptor.id)
            .unwrap()
    );
    assert!(
        acceptor
            .secure_store
            .exist_crypt_public_key(&initiator.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&initiator.secure_store, &acceptor.id),
        Some(acceptor.spki())
    );
    assert_eq!(
        initiator
            .secure_store
            .peer_min_transport_version(&acceptor.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&acceptor.secure_store, &initiator.id),
        Some(initiator.spki())
    );
    assert_eq!(
        acceptor
            .secure_store
            .peer_min_transport_version(&initiator.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    // Immediately connect via SyncResolver: mTLS heartbeat + wss:// work with zero bootstrap!
    initiator
        .sync_runtime_dao
        .insert_or_update_sync_info(&acceptor.sync_info_for_peer(), None)
        .unwrap();
    let state = initiator.resolve_peer(&acceptor.id, false).await;
    assert_eq!(state, sync_state::CONNECTED);
    wait_until(|| {
        initiator.ws_sessions.is_session_tls(&acceptor.id) == Some(true)
            && acceptor.ws_sessions.is_session_tls(&initiator.id) == Some(true)
    })
    .await;

    initiator.stop().await;
    acceptor.stop().await;
}

#[tokio::test]
async fn pairing_v3_pin_rotation_and_refresh_offer_preserve_tls_channel_binding() {
    let initiator = Step6Peer::start("pair-rot-init", true).await;
    let acceptor = Step6Peer::start("pair-rot-acc", true).await;

    let session_id = match initiator
        .pairing_service
        .start_pairing(&acceptor.id, &acceptor.id, &acceptor.endpoint())
        .await
    {
        PairingV3StartResult::Started { session_id, .. } => session_id,
        other => panic!("expected Started, got {other:?}"),
    };
    let (pin1, gen1) = acceptor
        .displayed_pin_for(&initiator.id)
        .expect("initial PIN");

    // Submit a wrong PIN to trigger immediate acceptor PIN rotation to generation 2.
    let wrong_pin = if pin1 == "000000" { "000001" } else { "000000" };
    let wrong_res = initiator
        .pairing_service
        .submit_pin(&session_id, wrong_pin, &acceptor.endpoint())
        .await;
    assert!(matches!(
        wrong_res,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingProofInvalid)
    ));

    // Wait for acceptor to rotate to generation 2.
    wait_until(|| {
        acceptor
            .displayed_pin_for(&initiator.id)
            .is_some_and(|(_, generation)| generation > gen1)
    })
    .await;

    // Refresh the offer over session-pinned mTLS and complete with the rotated PIN.
    let refreshed = initiator
        .pairing_service
        .refresh_offer(&session_id, &acceptor.endpoint())
        .await;
    assert!(
        matches!(refreshed, PairingV3RefreshResult::Refreshed { token_generation, .. } if token_generation > gen1),
        "got {refreshed:?}"
    );

    let (pin2, _) = acceptor.displayed_pin_for(&initiator.id).unwrap();
    assert_ne!(pin1, pin2);
    let completed = initiator
        .pairing_service
        .submit_pin(&session_id, &pin2, &acceptor.endpoint())
        .await;
    assert!(
        matches!(completed, PairingV3PinResult::Paired { .. }),
        "got {completed:?}"
    );
    assert_eq!(
        pinned_spki(&initiator.secure_store, &acceptor.id),
        Some(acceptor.spki())
    );
    assert_eq!(
        pinned_spki(&acceptor.secure_store, &initiator.id),
        Some(initiator.spki())
    );

    initiator.stop().await;
    acceptor.stop().await;
}

#[tokio::test]
async fn pairing_v3_v4_initiator_pairs_smoothly_with_legacy_v3_plaintext_acceptor() {
    let initiator = Step6Peer::start("pair-v4-init", true).await;
    let legacy_acceptor = Step6Peer::start("pair-v3-acc", false).await;

    let session_id = match initiator
        .pairing_service
        .start_pairing(
            &legacy_acceptor.id,
            &legacy_acceptor.id,
            &legacy_acceptor.endpoint(),
        )
        .await
    {
        PairingV3StartResult::Started { session_id, .. } => session_id,
        other => panic!("expected Started, got {other:?}"),
    };

    let (pin, _) = legacy_acceptor
        .displayed_pin_for(&initiator.id)
        .expect("legacy acceptor PIN");
    let completed = initiator
        .pairing_service
        .submit_pin(&session_id, &pin, &legacy_acceptor.endpoint())
        .await;
    assert!(
        matches!(completed, PairingV3PinResult::Paired { .. }),
        "got {completed:?}"
    );

    // Paired over v3 plaintext: CryptPublicKey persisted, no TLS pin, min_transport_version = 3.
    assert!(
        initiator
            .secure_store
            .exist_crypt_public_key(&legacy_acceptor.id)
            .unwrap()
    );
    assert!(
        legacy_acceptor
            .secure_store
            .exist_crypt_public_key(&initiator.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&initiator.secure_store, &legacy_acceptor.id),
        None
    );
    assert_eq!(
        initiator
            .secure_store
            .peer_min_transport_version(&legacy_acceptor.id)
            .unwrap(),
        3
    );

    initiator.stop().await;
    legacy_acceptor.stop().await;
}

#[tokio::test]
async fn pairing_v3_tls_channel_binding_rejects_mitm_and_downgrade_tampering() {
    let acceptor = Step6Peer::start("mitm-acc", true).await;
    let init_keys = SecureKeyPair::generate();
    let init_spki = [0x11u8; 32];
    let wrong_spki = [0x22u8; 32];
    let ciphersuite = Spake2PakeProvider::new().ciphersuite().to_owned();

    let make_signed_intent = |caller_id: &str, tls_spki: Option<Vec<u8>>| {
        let mut intent = PairingIntentV3 {
            protocol_version: 3,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: caller_id.into(),
            target_app_instance_id: acceptor.id.clone(),
            initiator_display_name: "MITM".into(),
            initiator_sign_public_key: init_keys.sign_public_key_bytes(),
            initiator_crypt_public_key: init_keys.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![ciphersuite.clone()],
            signature: Vec::new(),
            initiator_tls_spki_sha256: tls_spki,
        };
        intent.signature = sign_data(
            &init_keys.sign.secret,
            &encode_intent_signature_payload(&intent),
        );
        intent
    };

    // 1. Acceptor rejects `intent` over TLS when `initiatorTlsSpkiSha256` != actual client cert.
    let bad_intent = make_signed_intent("mitm-init", Some(wrong_spki.to_vec()));
    let intent_err = acceptor
        .pairing_service
        .handle_intent_with_tls(
            &bad_intent,
            "mitm-init",
            Some("127.0.0.1"),
            Some(init_spki),
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(intent_err, PairingV3ErrorCode::PairingIdentityInvalid);

    // 2. Acceptor rejects `proof` when client switches to a different TLS client cert mid-session.
    let good_intent = make_signed_intent("mitm-init-2", Some(init_spki.to_vec()));
    let offer = acceptor
        .pairing_service
        .handle_intent_with_tls(
            &good_intent,
            "mitm-init-2",
            Some("127.0.0.1"),
            Some(init_spki),
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        offer.acceptor_tls_spki_sha256.as_deref(),
        Some(acceptor.spki().as_slice())
    );

    let mut pake_share = vec![0u8; 65];
    pake_share[0] = 0x04;
    let dummy_proof = PairingProofV3 {
        session_id: offer.session_id.clone(),
        token_generation: offer.token_generation,
        initiator_pake_share: pake_share,
        transcript_hash: vec![0u8; 32],
        initiator_key_confirmation: vec![0u8; 32],
        initiator_identity_signature: vec![0u8; 64],
    };
    let swapped_cert_err = acceptor
        .pairing_service
        .handle_proof_with_tls(
            &dummy_proof,
            "mitm-init-2",
            Some("127.0.0.1"),
            Some(wrong_spki),
        )
        .await
        .unwrap_err();
    assert_eq!(swapped_cert_err, PairingV3ErrorCode::PairingIdentityInvalid);

    // 3. Initiator rejects TLS stripping (`acceptorTlsSpkiSha256: None` on TLS) and SPKI mismatch.
    // Construct a mock transport that forwards the real signed intent to the acceptor, then
    // tampers with `acceptor_tls_spki_sha256` or `observed_server_spki`.
    let stripped_transport = Arc::new(DynamicTamperingOfferTransport {
        acceptor: acceptor.pairing_service.clone(),
        observed_server_spki: acceptor.spki(),
        strip_acceptor_spki: true,
    });
    let (stripped_init, _, _) = crate::pairing::test_support::service(
        "stripped-init",
        crate::pairing::test_support::Options::default(),
        stripped_transport,
    );
    let stripped_res = stripped_init
        .start_pairing(&acceptor.id, "Acceptor", &HostAndPort::new(LOOPBACK, 12345))
        .await;
    assert!(
        matches!(
            stripped_res,
            PairingV3StartResult::Refused(PairingV3ErrorCode::PairingTranscriptMismatch)
        ),
        "expected PairingTranscriptMismatch for stripped TLS offer, got {stripped_res:?}"
    );

    let mismatch_transport = Arc::new(DynamicTamperingOfferTransport {
        acceptor: acceptor.pairing_service.clone(),
        observed_server_spki: wrong_spki,
        strip_acceptor_spki: false,
    });
    let (mismatch_init, _, _) = crate::pairing::test_support::service(
        "mismatch-init",
        crate::pairing::test_support::Options::default(),
        mismatch_transport,
    );
    let mismatch_res = mismatch_init
        .start_pairing(&acceptor.id, "Acceptor", &HostAndPort::new(LOOPBACK, 12345))
        .await;
    assert!(
        matches!(
            mismatch_res,
            PairingV3StartResult::Refused(PairingV3ErrorCode::PairingIdentityInvalid)
        ),
        "expected PairingIdentityInvalid for mismatched server SPKI, got {mismatch_res:?}"
    );

    acceptor.stop().await;
}

/// Forwards the initiator's real signed intent to a real acceptor to get a cryptographically valid
/// `PairingOfferV3`, then tampers with `acceptor_tls_spki_sha256` or `observed_server_spki`.
struct DynamicTamperingOfferTransport {
    acceptor: Arc<PairingProtocolV3Service>,
    observed_server_spki: SpkiSha256,
    strip_acceptor_spki: bool,
}

impl PairingV3Transport for DynamicTamperingOfferTransport {
    fn send_intent<'a>(
        &'a self,
        _intent: &'a PairingIntentV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async { Err(ClientApiError::UnknownError) })
    }

    fn send_intent_with_tls<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        _to: &'a HostAndPort,
        _pinned_server_spki: Option<SpkiSha256>,
    ) -> BoxFuture<'a, ClientApiResult<PairingIntentResponse>> {
        let acceptor = self.acceptor.clone();
        let observed = self.observed_server_spki;
        let strip = self.strip_acceptor_spki;
        let intent = intent.clone();
        Box::pin(async move {
            let client_spki: SpkiSha256 = intent
                .initiator_tls_spki_sha256
                .as_deref()
                .unwrap()
                .try_into()
                .unwrap();
            let mut offer = acceptor
                .handle_intent_with_tls(
                    &intent,
                    &intent.initiator_app_instance_id,
                    Some("127.0.0.1"),
                    Some(client_spki),
                    true,
                )
                .await
                .unwrap();
            if strip {
                offer.acceptor_tls_spki_sha256 = None;
            }
            Ok(PairingIntentResponse {
                offer,
                observed_server_spki: Some(observed),
            })
        })
    }

    fn send_proof<'a>(
        &'a self,
        _proof: &'a PairingProofV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async { Err(ClientApiError::UnknownError) })
    }

    fn send_commit<'a>(
        &'a self,
        _commit: &'a PairingCommitV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        Box::pin(async { Err(ClientApiError::UnknownError) })
    }

    fn send_cancel<'a>(
        &'a self,
        _cancel: &'a PairingCancelV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn qr_token_service_embeds_tls_spki_and_trust_route_enforces_qr_tls_binding() {
    let desktop = Step6Peer::start("qr-desktop", true).await;
    let mut qr_rx = desktop.qr_token_service.subscribe();
    desktop
        .qr_token_service
        .start(&tokio::runtime::Handle::current());

    // 1. Decoded QR payload embeds desktop's `tlsCertSpkiSha256`.
    let qr_state = tokio::time::timeout(Duration::from_secs(2), async {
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
    assert!(qr_state.active);
    let payload = qr_state.payload.expect("active QR must have payload");
    let (decoded_sync_info, live_token) = qr_code::decode(&payload).expect("valid QR sync info");
    assert_eq!(
        decoded_sync_info.app_info.tls_cert_spki_sha256.as_deref(),
        Some(desktop.spki().as_slice())
    );
    assert_eq!(
        decoded_sync_info.app_info.max_transport_version,
        Some(MAX_TRANSPORT_VERSION)
    );

    let mobile_keys = Arc::new(SecureKeyPair::generate());
    let mobile_tls = Arc::new(TlsIdentity::generate());
    let mobile_spki = *mobile_tls.spki_sha256();
    let mobile_store = Arc::new(SecureStore::with_tls_identity(
        mobile_keys.clone(),
        mobile_tls,
        Arc::new(SqlSecureDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        ))),
    ));
    let trust_https_url = desktop.endpoint().https_url("sync/trust");
    let trust_http_url = desktop.endpoint().url("sync/trust");

    let build_trust_request = |timestamp: i64,
                               client_spki: Option<Vec<u8>>,
                               client_sig: Option<Vec<u8>>|
     -> TrustRequest {
        let pairing_request = PairingRequest {
            sign_public_key: mobile_keys.sign_public_key_bytes(),
            crypt_public_key: mobile_keys.crypt_public_key_bytes(),
            token: live_token,
            timestamp,
        };
        let signature = sign_pairing_request(&mobile_keys.sign.secret, &pairing_request);
        TrustRequest {
            pairing_request,
            signature,
            client_tls_spki_sha256: client_spki,
            client_tls_spki_signature: client_sig,
        }
    };

    let send_mtls_trust = |peer_id: &str, req: &TrustRequest| {
        let client = PasteClient::new(peer_id.to_owned(), mobile_store.clone());
        let url = trust_https_url.clone();
        let desktop_spki = desktop.spki();
        let req = req.clone();
        async move {
            client
                .post_session_pinned_mtls(
                    &req,
                    desktop_spki,
                    None,
                    reqwest::header::HeaderMap::new(),
                    &url,
                    DEFAULT_TIMEOUT,
                )
                .await
                .unwrap()
        }
    };

    let now = crosspaste_core::time::now_epoch_millis();

    // 2. Forged `clientTlsSpkiSignature` -> SIGN_INVALID, neither key nor pin persisted.
    let bad_sig_req = build_trust_request(now, Some(mobile_spki.to_vec()), Some(vec![0xAAu8; 64]));
    let bad_sig_resp = send_mtls_trust("qr-bad-sig", &bad_sig_req).await;
    let fail: FailResponse = serde_json::from_slice(&bad_sig_resp.body).unwrap();
    assert_eq!(fail.error_code, StandardErrorCode::SIGN_INVALID.code());
    assert!(
        !desktop
            .secure_store
            .exist_crypt_public_key("qr-bad-sig")
            .unwrap()
    );
    assert_eq!(pinned_spki(&desktop.secure_store, "qr-bad-sig"), None);

    // 3. Mismatched `clientTlsSpkiSha256` != actual mTLS client cert -> UNTRUSTED_IDENTITY.
    let other_spki = [0x99u8; 32];
    let other_sig = sign_qr_tls_binding(&mobile_keys.sign.secret, live_token, now, &other_spki);
    let wrong_spki_req = build_trust_request(now, Some(other_spki.to_vec()), Some(other_sig));
    let wrong_spki_resp = send_mtls_trust("qr-wrong-spki", &wrong_spki_req).await;
    let fail: FailResponse = serde_json::from_slice(&wrong_spki_resp.body).unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );
    assert!(
        !desktop
            .secure_store
            .exist_crypt_public_key("qr-wrong-spki")
            .unwrap()
    );

    // 4. Half-specified (SPKI without signature) -> TRUST_FAIL.
    let half_req = build_trust_request(now, Some(mobile_spki.to_vec()), None);
    let half_resp = send_mtls_trust("qr-half", &half_req).await;
    let fail: FailResponse = serde_json::from_slice(&half_resp.body).unwrap();
    assert_eq!(fail.error_code, StandardErrorCode::TRUST_FAIL.code());
    assert!(
        !desktop
            .secure_store
            .exist_crypt_public_key("qr-half")
            .unwrap()
    );

    // 5. Plaintext request carrying `clientTlsSpkiSha256` -> UNTRUSTED_IDENTITY.
    let valid_sig_plain =
        sign_qr_tls_binding(&mobile_keys.sign.secret, live_token, now, &mobile_spki);
    let plain_tls_req = build_trust_request(now, Some(mobile_spki.to_vec()), Some(valid_sig_plain));
    let plain_resp = reqwest::Client::new()
        .post(&trust_http_url)
        .header(HEADER_APP_INSTANCE_ID, "qr-plain-tls")
        .json(&plain_tls_req)
        .send()
        .await
        .unwrap();
    let fail: FailResponse = plain_resp.json().await.unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );
    assert!(
        !desktop
            .secure_store
            .exist_crypt_public_key("qr-plain-tls")
            .unwrap()
    );

    // 6. Valid v4 QR trust over mTLS -> 200 OK + atomic CryptPublicKey & PeerTransportSecurity(spki, 4).
    let valid_sig = sign_qr_tls_binding(&mobile_keys.sign.secret, live_token, now, &mobile_spki);
    let valid_req = build_trust_request(now, Some(mobile_spki.to_vec()), Some(valid_sig));
    let ok_resp = send_mtls_trust("qr-mobile", &valid_req).await;
    assert_eq!(ok_resp.status, reqwest::StatusCode::OK);
    let trust_resp: TrustResponse = serde_json::from_slice(&ok_resp.body).unwrap();
    let desktop_sign_pub = decode_public_key(&trust_resp.pairing_response.sign_public_key).unwrap();
    assert!(verify_pairing_response(
        &desktop_sign_pub,
        &trust_resp.pairing_response,
        &trust_resp.signature
    ));
    assert!(
        desktop
            .secure_store
            .exist_crypt_public_key("qr-mobile")
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&desktop.secure_store, "qr-mobile"),
        Some(mobile_spki)
    );
    assert_eq!(
        desktop
            .secure_store
            .peer_min_transport_version("qr-mobile")
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    // 7. Legacy v3 QR trust (both TLS fields None) over plaintext still succeeds without TLS pin.
    let legacy_req = build_trust_request(now, None, None);
    let legacy_resp = reqwest::Client::new()
        .post(&trust_http_url)
        .header(HEADER_APP_INSTANCE_ID, "qr-legacy-v3")
        .json(&legacy_req)
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_resp.status(), reqwest::StatusCode::OK);
    assert!(
        desktop
            .secure_store
            .exist_crypt_public_key("qr-legacy-v3")
            .unwrap()
    );
    assert_eq!(pinned_spki(&desktop.secure_store, "qr-legacy-v3"), None);
    assert_eq!(
        desktop
            .secure_store
            .peer_min_transport_version("qr-legacy-v3")
            .unwrap(),
        3
    );

    desktop.stop().await;
}

#[tokio::test]
async fn unauthenticated_bootstrap_decrypt_fail_preserves_live_ws_and_pinned_keys() {
    // Subcase 1: Peer A has a live authenticated plaintext WS to legacy Peer B, while A's cached
    // endpoint points to a rogue/stale v4 server returning DECRYPT_FAIL on bootstrap challenge.
    let peer_a = Step6Peer::start("peer-z-guard", true).await;
    let peer_b = Step6Peer::start("peer-a-guard", false).await;
    pair_v3_mutually(&peer_a, &peer_b);

    let state = peer_a.resolve_peer(&peer_b.id, false).await;
    assert_eq!(state, sync_state::CONNECTED);
    wait_until(|| peer_a.ws_sessions.is_session_tls(&peer_b.id) == Some(false)).await;

    // Spin up a rogue TLS server returning `DECRYPT_FAIL` on `/sync/tls/bootstrap/challenge`.
    let rogue_store = Arc::new(SecureStore::in_memory());
    let rogue_router = Router::new().route(
        TLS_BOOTSTRAP_CHALLENGE_PATH,
        get(|| async { crate::net::response::fail_response(StandardErrorCode::DECRYPT_FAIL) }),
    );
    let (rogue_port_tx, _rogue_port_rx) = watch::channel(0u16);
    let rogue_server = PasteServer::new(0, rogue_router, rogue_port_tx)
        .with_tls(rogue_store)
        .unwrap();
    let rogue_port = rogue_server.start().await.unwrap();

    // Point A's stored port for B at the rogue server (simulating a stale endpoint while the
    // existing authenticated WS to real B is still alive) and mark B as v4-capable.
    let mut stale_info = peer_b.sync_info_for_peer();
    stale_info.endpoint_info.port = i32::from(rogue_port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&stale_info, None)
        .unwrap();
    peer_a.sync_resolver.note_peer_v4_capable(&peer_b.id);

    // `verify_connection` tries bootstrap -> receives unauthenticated DECRYPT_FAIL -> MUST keep
    // the live authenticated WS open and MUST NOT delete the pairing key!
    let verified_state = peer_a.resolve_peer(&peer_b.id, false).await;
    assert_eq!(verified_state, sync_state::CONNECTED);
    assert!(
        peer_a.ws_sessions.is_connected(&peer_b.id),
        "live authenticated WS must stay open after unauthenticated bootstrap DECRYPT_FAIL"
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(&peer_b.id)
            .unwrap(),
        "valid pairing key must not be deleted on unauthenticated bootstrap DECRYPT_FAIL"
    );

    // Subcase 2: When Peer A ALREADY pinned Peer B's SPKI, hitting a rogue server presenting a
    // different certificate that returns DECRYPT_FAIL must fail with UNTRUSTED_IDENTITY BEFORE
    // parsing the error body, preserving the pairing key and TLS pin.
    peer_a
        .secure_store
        .save_peer_tls_pin(&peer_b.id, &peer_b.spki(), MAX_TRANSPORT_VERSION)
        .unwrap();
    let rogue_err = peer_a
        .sync_client_api
        .bootstrap_tls_pin(&peer_b.id, &HostAndPort::new(LOOPBACK, rogue_port))
        .await
        .unwrap_err();
    match rogue_err {
        ClientApiError::Failure(fail) => {
            assert_eq!(
                fail.error_code,
                StandardErrorCode::UNTRUSTED_IDENTITY.code(),
                "mismatched server cert must be rejected as UNTRUSTED_IDENTITY before parsing DECRYPT_FAIL"
            );
        }
        other => panic!("expected UNTRUSTED_IDENTITY, got {other:?}"),
    }
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(&peer_b.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, &peer_b.id),
        Some(peer_b.spki())
    );

    rogue_server.stop().await;
    peer_a.stop().await;
    peer_b.stop().await;
}

#[tokio::test]
async fn server_confirm_closes_existing_plaintext_ws_after_v4_ratchet() {
    let client = Step6Peer::start("ws-close-client", true).await;
    let server = Step6Peer::start("ws-close-server", true).await;
    pair_v3_mutually(&client, &server);

    // Open a legacy plaintext ws:// session before either side ratchets to v4.
    client
        .ws_connector
        .connect_now(&server.id, server.endpoint());
    wait_until(|| {
        client.ws_sessions.is_session_tls(&server.id) == Some(false)
            && server.ws_sessions.is_session_tls(&client.id) == Some(false)
    })
    .await;

    // Execute raw Step 1 + Step 2 directly against server without closing client's WS (simulating
    // confirm response loss where only server persisted min_transport_version = 4).
    let challenge_url = server
        .endpoint()
        .https_url(TLS_BOOTSTRAP_CHALLENGE_PATH.trim_start_matches('/'));
    let confirm_url = server
        .endpoint()
        .https_url(TLS_BOOTSTRAP_CONFIRM_PATH.trim_start_matches('/'));
    let (challenge_resp, observed_server_spki) = client
        .paste_client
        .get_recording_mtls(&server.id, &challenge_url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    let challenge: TlsBootstrapChallengeResponse =
        serde_json::from_slice(&challenge_resp.body).unwrap();
    let processor = client
        .secure_store
        .get_message_processor(&server.id)
        .unwrap();
    let client_nonce = random_bytes(TLS_BOOTSTRAP_NONCE_SIZE);
    let transcript = TlsBootstrapTranscript {
        initiator_app_instance_id: &client.id,
        responder_app_instance_id: &server.id,
        client_spki_sha256: &client.spki(),
        server_spki_sha256: &observed_server_spki,
        challenge_id: &challenge.challenge_id,
        client_nonce: &client_nonce,
        server_nonce: &challenge.server_nonce,
    };
    let client_mac = compute_client_bootstrap_mac(&processor, &transcript).to_vec();
    let confirm_req = TlsBootstrapConfirmRequest {
        challenge_id: challenge.challenge_id,
        client_nonce,
        client_spki_sha256: client.spki().to_vec(),
        client_mac,
    };
    let confirm_resp = client
        .paste_client
        .post_session_pinned_mtls(
            &confirm_req,
            observed_server_spki,
            Some(&server.id),
            reqwest::header::HeaderMap::new(),
            &confirm_url,
            DEFAULT_TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(confirm_resp.status, reqwest::StatusCode::OK);
    assert_eq!(
        server
            .secure_store
            .peer_min_transport_version(&client.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    // Server must immediately close the pre-existing plaintext ws:// session upon ratcheting to v4.
    wait_until(|| !server.ws_sessions.is_connected(&client.id)).await;
    wait_until(|| !client.ws_sessions.is_connected(&server.id)).await;

    client.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn v4_acceptor_rejects_plaintext_intent_carrying_initiator_tls_spki_while_allowing_legacy_v3()
{
    let acceptor = Step6Peer::start("v4-acc-downgrade", true).await;
    let init_keys = SecureKeyPair::generate();
    let ciphersuite = Spake2PakeProvider::new().ciphersuite().to_owned();

    let make_intent = |caller_id: &str, spki: Option<Vec<u8>>| {
        let mut intent = PairingIntentV3 {
            protocol_version: 3,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: caller_id.into(),
            target_app_instance_id: acceptor.id.clone(),
            initiator_display_name: "Peer".into(),
            initiator_sign_public_key: init_keys.sign_public_key_bytes(),
            initiator_crypt_public_key: init_keys.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![ciphersuite.clone()],
            signature: Vec::new(),
            initiator_tls_spki_sha256: spki,
        };
        intent.signature = sign_data(
            &init_keys.sign.secret,
            &encode_intent_signature_payload(&intent),
        );
        intent
    };

    // 1. A v4 initiator intent carrying `initiatorTlsSpkiSha256` arriving over plaintext HTTP on
    // a v4 acceptor must be rejected instead of silently downgrading to unpinned v3 pairing.
    let v4_plain_intent = make_intent("v4-plain-init", Some([0x33u8; 32].to_vec()));
    let err = acceptor
        .pairing_service
        .handle_intent_with_tls(
            &v4_plain_intent,
            "v4-plain-init",
            Some("127.0.0.1"),
            None,
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(err, PairingV3ErrorCode::PairingIdentityInvalid);

    // 2. A legacy v3 initiator intent (no `initiatorTlsSpkiSha256`) over plaintext HTTP still
    // succeeds cleanly without TLS binding.
    let legacy_intent = make_intent("legacy-v3-init", None);
    let offer = acceptor
        .pairing_service
        .handle_intent_with_tls(
            &legacy_intent,
            "legacy-v3-init",
            Some("127.0.0.1"),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(offer.acceptor_tls_spki_sha256, None);

    acceptor.stop().await;
}

async fn wait_for_qr_slot(
    qr: &QrTokenService,
    previous_token_id: Option<[u8; 8]>,
) -> crate::pairing::qr_token_service::ActiveQrSecret {
    let mut rx = qr.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(slot) = qr.current_qr_slot_for_test()
                && previous_token_id.is_none_or(|prev| slot.qr_token_id != prev)
            {
                return slot;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("active QR slot emitted")
}

#[tokio::test]
async fn pairing_v3_qr_uri_tls_e2e_and_immediate_rotation() {
    let desktop = Step6Peer::start("qr-v3-desktop", true).await;
    let mobile = Step6Peer::start("qr-v3-mobile", true).await;

    // 1. Before the QR page is opened, `POST /sync/pairing/v3/qr/intent` is refused.
    let closed_uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: desktop.id.clone(),
        port: desktop.port,
        hosts: vec!["192.168.1.42".into()],
        qr_token_id: [0x11; 8],
        qr_secret: encode_qr_secret(&[0x22; 16]),
        sign_key_fingerprint: key_fingerprint::sha256(
            &desktop
                .secure_store
                .secure_key_pair()
                .sign_public_key_bytes(),
        ),
        tls_spki_sha256: Some(desktop.spki()),
        device_name: Some("Desktop".into()),
        platform: Some("macos".into()),
    };
    assert_eq!(
        mobile
            .pairing_service
            .pair_by_qr_uri(&closed_uri, &desktop.endpoint())
            .await,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingDisabled)
    );

    // 2. Open the QR page: Phase 1 keeps rendering the legacy Base64 payload while
    // simultaneously serving QR-v3 `qr_token_id` + 128-bit `qr_secret`.
    desktop
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let slot = wait_for_qr_slot(&desktop.qr_token_service, None).await;
    let legacy_payload = desktop
        .qr_token_service
        .current_state()
        .payload
        .expect("Phase 1 QR payload");
    assert!(qr_code::decode(&legacy_payload).is_ok());

    let uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: desktop.id.clone(),
        port: desktop.port,
        hosts: vec!["192.168.1.42".into()],
        qr_token_id: slot.qr_token_id,
        qr_secret: (*slot.secret).clone(),
        sign_key_fingerprint: key_fingerprint::sha256(
            &desktop
                .secure_store
                .secure_key_pair()
                .sign_public_key_bytes(),
        ),
        tls_spki_sha256: Some(desktop.spki()),
        device_name: Some("Desktop".into()),
        platform: Some("macos".into()),
    };

    // Pre-open a bystander QR session on the SAME `qr_token_id` before the legitimate peer commits.
    let pre_bystander_keys = SecureKeyPair::generate();
    let pre_bystander_spki = [0x51u8; 32];
    let mut pre_bystander_intent = PairingQrIntentV3 {
        protocol_version: 3,
        request_id: random_bytes(REQUEST_ID_SIZE),
        initiator_app_instance_id: "pre-opened-bystander".into(),
        target_app_instance_id: desktop.id.clone(),
        initiator_display_name: "Bystander".into(),
        initiator_sign_public_key: pre_bystander_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: pre_bystander_keys.crypt_public_key_bytes(),
        initiator_nonce: random_bytes(NONCE_SIZE),
        supported_ciphersuites: vec![Spake2PakeProvider::new().ciphersuite().to_owned()],
        qr_token_id: slot.qr_token_id.to_vec(),
        signature: Vec::new(),
        initiator_tls_spki_sha256: Some(pre_bystander_spki.to_vec()),
    };
    pre_bystander_intent.signature = sign_data(
        &pre_bystander_keys.sign.secret,
        &encode_qr_intent_signature_payload(&pre_bystander_intent),
    );
    let pre_bystander_offer = desktop
        .pairing_service
        .handle_qr_intent_with_tls(
            &pre_bystander_intent,
            "pre-opened-bystander",
            Some("127.0.0.1"),
            Some(pre_bystander_spki),
            true,
        )
        .await
        .expect("bystander pre-opened session before commit");
    let pre_bystander_sid: String = pre_bystander_offer
        .session_id
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    // 3. Full automated QR-v3 handshake over strictly Server-SPKI-pinned TLS 1.3.
    let result = mobile
        .pairing_service
        .pair_by_qr_uri(&uri, &desktop.endpoint())
        .await;
    assert_eq!(
        result,
        PairingV3PinResult::Paired {
            peer_app_instance_id: desktop.id.clone(),
        }
    );

    // The pre-opened bystander session on the consumed `qr_token_id` must be cancelled immediately.
    assert_eq!(
        desktop
            .pairing_service
            .session_store()
            .get(&pre_bystander_sid)
            .unwrap()
            .state,
        crate::pairing::session_state::PairingSessionState::Cancelled
    );

    // 4. QR sessions never pop up manual PIN cards in the acceptor's UI stack.
    assert!(
        desktop
            .pairing_service
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .is_empty()
    );

    // 5. Both sides atomically persisted ECDH crypt public key + v4 TLS SPKI pin.
    assert!(
        desktop
            .secure_store
            .exist_crypt_public_key(&mobile.id)
            .unwrap()
    );
    assert!(
        mobile
            .secure_store
            .exist_crypt_public_key(&desktop.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&desktop.secure_store, &mobile.id),
        Some(mobile.spki())
    );
    assert_eq!(
        pinned_spki(&mobile.secure_store, &desktop.id),
        Some(desktop.spki())
    );
    assert_eq!(
        desktop
            .secure_store
            .peer_min_transport_version(&mobile.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        mobile
            .secure_store
            .peer_min_transport_version(&desktop.id)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    // 6. Commit immediately consumed & rotated the QR slot without grace so bystanders cannot
    // reuse the just-paired frame.
    assert!(
        desktop
            .qr_token_service
            .lookup_qr_secret(&slot.qr_token_id)
            .is_none()
    );
    let next_slot = wait_for_qr_slot(&desktop.qr_token_service, Some(slot.qr_token_id)).await;
    assert_ne!(next_slot.qr_token_id, slot.qr_token_id);

    // Replaying the consumed URI from another mobile fails with PairingPinExpired.
    let bystander = Step6Peer::start("qr-v3-bystander", true).await;
    assert_eq!(
        bystander
            .pairing_service
            .pair_by_qr_uri(&uri, &desktop.endpoint())
            .await,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingPinExpired)
    );

    desktop.qr_token_service.stop();
    bystander.stop().await;
    mobile.stop().await;
    desktop.stop().await;
}

#[tokio::test]
async fn pairing_v3_qr_enforces_security_boundaries_and_degraded_plaintext_and_grace() {
    let desktop = Step6Peer::start("qr-sec-desktop", true).await;
    let mobile = Step6Peer::start("qr-sec-mobile", true).await;
    desktop
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let slot = wait_for_qr_slot(&desktop.qr_token_service, None).await;
    let desktop_sign_fp = key_fingerprint::sha256(
        &desktop
            .secure_store
            .secure_key_pair()
            .sign_public_key_bytes(),
    );

    // 1. Plaintext downgrade against a TLS-bound QR slot is strictly rejected.
    let mut downgraded_uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: desktop.id.clone(),
        port: desktop.port,
        hosts: vec!["192.168.1.42".into()],
        qr_token_id: slot.qr_token_id,
        qr_secret: (*slot.secret).clone(),
        sign_key_fingerprint: desktop_sign_fp,
        tls_spki_sha256: None, // attacker strips `t` to force plaintext HTTP
        device_name: None,
        platform: None,
    };
    assert_eq!(
        mobile
            .pairing_service
            .pair_by_qr_uri(&downgraded_uri, &desktop.endpoint())
            .await,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingIdentityInvalid)
    );

    // 2. Wrong `t` (Server TLS SPKI pin) fails at TLS handshake without falling back to HTTP.
    downgraded_uri.tls_spki_sha256 = Some([0xEE; 32]);
    assert!(matches!(
        mobile
            .pairing_service
            .pair_by_qr_uri(&downgraded_uri, &desktop.endpoint())
            .await,
        PairingV3PinResult::NetworkError {
            commit_pending: false,
            ..
        }
    ));

    // 3. Wrong `k` (signing public key fingerprint) aborts locally before sending proof.
    let bad_k_uri = QrPairingUriV1 {
        sign_key_fingerprint: [0x99; 32],
        tls_spki_sha256: Some(desktop.spki()),
        ..downgraded_uri.clone()
    };
    assert_eq!(
        mobile
            .pairing_service
            .pair_by_qr_uri(&bad_k_uri, &desktop.endpoint())
            .await,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingIdentityInvalid)
    );

    // 4. Cross-mode domain separation: a manual `PairingIntentV3` signature is rejected by
    // `/sync/pairing/v3/qr/intent` even if `qrTokenId` is injected alongside the same fields.
    let init_keys = SecureKeyPair::generate();
    let suites = vec![Spake2PakeProvider::new().ciphersuite().to_owned()];
    let request_id = random_bytes(REQUEST_ID_SIZE);
    let nonce = random_bytes(NONCE_SIZE);
    let manual_intent = PairingIntentV3 {
        protocol_version: 3,
        request_id: request_id.clone(),
        initiator_app_instance_id: "cross-mode-peer".into(),
        target_app_instance_id: desktop.id.clone(),
        initiator_display_name: "Attacker".into(),
        initiator_sign_public_key: init_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: init_keys.crypt_public_key_bytes(),
        initiator_nonce: nonce.clone(),
        supported_ciphersuites: suites.clone(),
        signature: Vec::new(),
        initiator_tls_spki_sha256: Some(mobile.spki().to_vec()),
    };
    let manual_sig = sign_data(
        &init_keys.sign.secret,
        &encode_intent_signature_payload(&manual_intent),
    );
    let replayed_as_qr = PairingQrIntentV3 {
        protocol_version: 3,
        request_id,
        initiator_app_instance_id: "cross-mode-peer".into(),
        target_app_instance_id: desktop.id.clone(),
        initiator_display_name: "Attacker".into(),
        initiator_sign_public_key: init_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: init_keys.crypt_public_key_bytes(),
        initiator_nonce: nonce,
        supported_ciphersuites: suites,
        qr_token_id: slot.qr_token_id.to_vec(),
        signature: manual_sig,
        initiator_tls_spki_sha256: Some(mobile.spki().to_vec()),
    };
    assert_eq!(
        desktop
            .pairing_service
            .handle_qr_intent_with_tls(
                &replayed_as_qr,
                "cross-mode-peer",
                Some("127.0.0.1"),
                Some(mobile.spki()),
                true,
            )
            .await
            .unwrap_err(),
        PairingV3ErrorCode::PairingIdentityInvalid
    );

    // 5. Three wrong-secret proof attempts against the same QR slot immediately rotate it and
    // cancel any other pre-opened session bound to that invalidated `qr_token_id`.
    let fourth_keys = SecureKeyPair::generate();
    let fourth_spki = [0x61u8; 32];
    let mut fourth_intent = PairingQrIntentV3 {
        protocol_version: 3,
        request_id: random_bytes(REQUEST_ID_SIZE),
        initiator_app_instance_id: "pre-opened-fourth".into(),
        target_app_instance_id: desktop.id.clone(),
        initiator_display_name: "Fourth".into(),
        initiator_sign_public_key: fourth_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: fourth_keys.crypt_public_key_bytes(),
        initiator_nonce: random_bytes(NONCE_SIZE),
        supported_ciphersuites: vec![Spake2PakeProvider::new().ciphersuite().to_owned()],
        qr_token_id: slot.qr_token_id.to_vec(),
        signature: Vec::new(),
        initiator_tls_spki_sha256: Some(fourth_spki.to_vec()),
    };
    fourth_intent.signature = sign_data(
        &fourth_keys.sign.secret,
        &encode_qr_intent_signature_payload(&fourth_intent),
    );
    let fourth_offer = desktop
        .pairing_service
        .handle_qr_intent_with_tls(
            &fourth_intent,
            "pre-opened-fourth",
            Some("127.0.0.1"),
            Some(fourth_spki),
            true,
        )
        .await
        .expect("pre-opened 4th session before 3 failures");
    let fourth_sid: String = fourth_offer
        .session_id
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let wrong_s_uri = QrPairingUriV1 {
        qr_secret: encode_qr_secret(&[0xFF; 16]),
        tls_spki_sha256: Some(desktop.spki()),
        ..downgraded_uri.clone()
    };
    for _ in 0..3 {
        assert_eq!(
            mobile
                .pairing_service
                .pair_by_qr_uri(&wrong_s_uri, &desktop.endpoint())
                .await,
            PairingV3PinResult::Refused(PairingV3ErrorCode::PairingProofInvalid)
        );
    }
    assert!(
        desktop
            .qr_token_service
            .lookup_qr_secret(&slot.qr_token_id)
            .is_none()
    );
    assert_eq!(
        desktop
            .pairing_service
            .session_store()
            .get(&fourth_sid)
            .unwrap()
            .state,
        crate::pairing::session_state::PairingSessionState::Cancelled
    );
    let rotated = wait_for_qr_slot(&desktop.qr_token_service, Some(slot.qr_token_id)).await;
    assert_ne!(rotated.qr_token_id, slot.qr_token_id);

    // 6. Closing the QR screen mid-handshake cancels active pre-commit QR sessions.
    let mut mid_intent = PairingQrIntentV3 {
        protocol_version: 3,
        request_id: random_bytes(REQUEST_ID_SIZE),
        initiator_app_instance_id: "mid-close-peer".into(),
        target_app_instance_id: desktop.id.clone(),
        initiator_display_name: "Peer".into(),
        initiator_sign_public_key: init_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: init_keys.crypt_public_key_bytes(),
        initiator_nonce: random_bytes(NONCE_SIZE),
        supported_ciphersuites: vec![Spake2PakeProvider::new().ciphersuite().to_owned()],
        qr_token_id: rotated.qr_token_id.to_vec(),
        signature: Vec::new(),
        initiator_tls_spki_sha256: Some(mobile.spki().to_vec()),
    };
    mid_intent.signature = sign_data(
        &init_keys.sign.secret,
        &encode_qr_intent_signature_payload(&mid_intent),
    );
    let mid_offer = desktop
        .pairing_service
        .handle_qr_intent_with_tls(
            &mid_intent,
            "mid-close-peer",
            Some("127.0.0.1"),
            Some(mobile.spki()),
            true,
        )
        .await
        .expect("QR intent accepted while screen is open");
    desktop.qr_token_service.stop();
    desktop.pairing_service.cancel_active_qr_sessions().await;
    let mid_session_id = mid_offer
        .session_id
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(
        desktop
            .pairing_service
            .session_store()
            .get(&mid_session_id)
            .unwrap()
            .state,
        crate::pairing::session_state::PairingSessionState::Cancelled
    );

    mobile.stop().await;
    desktop.stop().await;

    // 7. Plaintext degraded acceptor (`enable_tls = false`) still pairs cleanly via SPAKE2 + `k`
    // and honors the 5-second post-rotation grace slot.
    let plain_desktop = Step6Peer::start("qr-plain-desktop", false).await;
    let plain_mobile = Step6Peer::start("qr-plain-mobile", false).await;
    plain_desktop
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let plain_slot = wait_for_qr_slot(&plain_desktop.qr_token_service, None).await;
    let plain_uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: plain_desktop.id.clone(),
        port: plain_desktop.port,
        hosts: vec!["192.168.1.42".into()],
        qr_token_id: plain_slot.qr_token_id,
        qr_secret: (*plain_slot.secret).clone(),
        sign_key_fingerprint: key_fingerprint::sha256(
            &plain_desktop
                .secure_store
                .secure_key_pair()
                .sign_public_key_bytes(),
        ),
        tls_spki_sha256: None,
        device_name: None,
        platform: None,
    };
    assert_eq!(
        plain_mobile
            .pairing_service
            .pair_by_qr_uri(&plain_uri, &plain_desktop.endpoint())
            .await,
        PairingV3PinResult::Paired {
            peer_app_instance_id: plain_desktop.id.clone(),
        }
    );
    assert!(
        plain_desktop
            .secure_store
            .exist_crypt_public_key(&plain_mobile.id)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&plain_desktop.secure_store, &plain_mobile.id),
        None
    );

    plain_desktop.qr_token_service.stop();
    plain_mobile.stop().await;
    plain_desktop.stop().await;
}

// ============================================================================
// Protocol v4 Client-Side TLS SPKI Pin Mismatch Recovery & Anti-Downgrade Tests
// (Aligned with CrossPaste/crosspaste-mobile PR #2844 / commit 58c69f2e)
// ============================================================================

#[tokio::test]
async fn reinstalled_v4_peer_with_new_spki_transitions_to_unverified_preserves_credentials_and_repairs()
 {
    const PEER_A_ID: &str = "pin-mismatch-z-client";
    const PEER_B_ID: &str = "pin-mismatch-a-reinstalled";

    let key_b_old = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let key_b_new = Arc::new(SecureKeyPair::generate());
    let tls_b_new = Arc::new(TlsIdentity::generate());

    // Peer B wiped its data / reinstalled with the SAME hardware appInstanceId, a brand-new
    // SecureKeyPair + TlsIdentity, and an empty CryptPublicKey table.
    let peer_b_new =
        Step6Peer::start_with_identity(PEER_B_ID, true, key_b_new.clone(), tls_b_new.clone(), None)
            .await;
    let peer_a = Step6Peer::start(PEER_A_ID, true).await;

    // A was previously paired & ratcheted to Protocol v4 with B's OLD identity.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &key_b_old.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_new.sync_info_for_peer(), None)
        .unwrap();

    // 0. Public `telnet_for_peer` remains strictly pinned (returns None, zero plaintext), while
    //    internal `probe_host` distinguishes PinMismatch from Failed.
    assert_eq!(
        peer_a
            .telnet_helper
            .telnet_for_peer(LOOPBACK, peer_b_new.port, Some(PEER_B_ID), FAST_TIMEOUT)
            .await,
        None
    );
    assert_eq!(
        peer_a
            .telnet_helper
            .probe_host(LOOPBACK, peer_b_new.port, Some(PEER_B_ID), FAST_TIMEOUT)
            .await,
        TelnetProbeOutcome::PinMismatch
    );

    // 1. Manual Refresh (ForceResolve) -> A detects SPKI mismatch + PeerNotPaired (DECRYPT_FAIL)
    //    and transitions to UNVERIFIED while preserving existing keys & v4 ratchet.
    let state = peer_a.resolve_peer(PEER_B_ID, true).await;
    assert_eq!(state, sync_state::UNVERIFIED);
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .connect_state,
        sync_state::UNVERIFIED
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_B_ID)
            .unwrap()
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(PEER_B_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_old.spki_sha256())
    );

    // 2. Background poll (Resolve while UNVERIFIED) must stay UNVERIFIED without kicking the user
    //    back to DISCONNECTED mid-pairing.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::UNVERIFIED
    );
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .connect_state,
        sync_state::UNVERIFIED
    );

    // 3. Pre-pairing UNVERIFIED helpers: strict pinned mode fails with TlsPinMismatch, while
    //    `allow_unpinned_tls_on_pin_mismatch = true` succeeds over anonymous TLS 1.3 despite old pin.
    assert_eq!(
        peer_a
            .sync_client_api
            .sync_info_for_peer(&peer_b_new.endpoint(), Some(PEER_B_ID), false)
            .await
            .unwrap_err(),
        ClientApiError::TlsPinMismatch
    );
    let (fetched_info, _) = peer_a
        .sync_client_api
        .sync_info_for_peer(&peer_b_new.endpoint(), Some(PEER_B_ID), true)
        .await
        .expect("unpinned TLS 1.3 /sync/syncInfo must succeed during UNVERIFIED re-verification");
    assert_eq!(fetched_info.app_info.app_instance_id, PEER_B_ID);

    assert_eq!(
        peer_a
            .sync_client_api
            .show_pairing_code_for_peer(&peer_b_new.endpoint(), Some(PEER_B_ID), false)
            .await
            .unwrap_err(),
        ClientApiError::TlsPinMismatch
    );
    peer_b_new.pairing_service.acceptance_window().close();
    peer_a
        .sync_client_api
        .show_pairing_code_for_peer(&peer_b_new.endpoint(), Some(PEER_B_ID), true)
        .await
        .expect("unpinned TLS 1.3 /sync/showPairingCode must open remote acceptance window");
    assert!(peer_b_new.pairing_service.acceptance_window().is_open());

    // 4. Pairing v3 PIN re-pairing over TLS 1.3 directly from UNVERIFIED without removing the
    //    device atomically rotates pinned SPKI to tls_b_new and converges to CONNECTED + wss://.
    let started = peer_a
        .pairing_service
        .start_pairing(PEER_B_ID, "Reinstalled MacBook", &peer_b_new.endpoint())
        .await;
    let PairingV3StartResult::Started { session_id, .. } = started else {
        panic!("expected Started, got {started:?}");
    };
    let (pin, _) = peer_b_new
        .displayed_pin_for(PEER_A_ID)
        .expect("acceptor must display PIN");
    let paired = peer_a
        .pairing_service
        .submit_pin(&session_id, &pin, &peer_b_new.endpoint())
        .await;
    assert_eq!(
        paired,
        PairingV3PinResult::Paired {
            peer_app_instance_id: PEER_B_ID.to_owned(),
        }
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_new.spki_sha256())
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(PEER_B_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::CONNECTED
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    // 5. QR Pairing v3 (`crosspaste://pair`) re-pairing from preserved-credentials UNVERIFIED also
    //    rotates the pin atomically and recovers to CONNECTED + wss://.
    peer_a.ws_sessions.close_peer(PEER_B_ID);
    peer_b_new.ws_sessions.close_peer(PEER_A_ID);
    peer_b_new
        .secure_store
        .delete_crypt_public_key(PEER_A_ID)
        .unwrap();
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &key_b_old.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    let mut reset_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    reset_row.connect_state = sync_state::DISCONNECTED;
    peer_a
        .sync_runtime_dao
        .update_connect_info(&reset_row)
        .unwrap();

    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );

    peer_b_new
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let slot = wait_for_qr_slot(&peer_b_new.qr_token_service, None).await;
    let uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: PEER_B_ID.to_owned(),
        port: peer_b_new.port,
        hosts: vec![LOOPBACK.to_owned()],
        qr_token_id: slot.qr_token_id,
        qr_secret: (*slot.secret).clone(),
        sign_key_fingerprint: key_fingerprint::sha256(&key_b_new.sign_public_key_bytes()),
        tls_spki_sha256: Some(*tls_b_new.spki_sha256()),
        device_name: Some("Reinstalled MacBook".to_owned()),
        platform: Some(Platform::MACOS.to_owned()),
    };
    assert_eq!(
        peer_a
            .pairing_service
            .pair_by_qr_uri(&uri, &peer_b_new.endpoint())
            .await,
        PairingV3PinResult::Paired {
            peer_app_instance_id: PEER_B_ID.to_owned(),
        }
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_new.spki_sha256())
    );
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::CONNECTED
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    // 6. Legacy QR `/sync/trust` WITH verified mTLS client SPKI binding rotates an already-ratcheted
    //    peer's SPKI cleanly (e.g. reinstalled mobile scanning desktop's QR code).
    let qr_token = qr_code::decode(
        peer_b_new
            .qr_token_service
            .current_state()
            .payload
            .as_deref()
            .expect("active QR payload"),
    )
    .expect("valid QR sync info")
    .1;
    let rotated_mobile_keys = SecureKeyPair::generate();
    let rotated_mobile_tls = TlsIdentity::generate();
    let pairing_req = PairingRequest {
        sign_public_key: rotated_mobile_keys.sign_public_key_bytes(),
        crypt_public_key: rotated_mobile_keys.crypt_public_key_bytes(),
        token: qr_token,
        timestamp: crosspaste_core::time::now_epoch_millis(),
    };
    let req_sig = sign_pairing_request(&rotated_mobile_keys.sign.secret, &pairing_req);
    let spki_sig = sign_qr_tls_binding(
        &rotated_mobile_keys.sign.secret,
        pairing_req.token,
        pairing_req.timestamp,
        rotated_mobile_tls.spki_sha256(),
    );
    let trust_req = TrustRequest {
        pairing_request: pairing_req,
        signature: req_sig,
        client_tls_spki_sha256: Some(rotated_mobile_tls.spki_sha256().to_vec()),
        client_tls_spki_signature: Some(spki_sig),
    };
    let mobile_tls_cfg =
        crate::net::tls::build_pinned_client_config(peer_b_new.spki(), &rotated_mobile_tls)
            .unwrap();
    let mobile_client = reqwest::Client::builder()
        .no_proxy()
        .tls_backend_preconfigured(mobile_tls_cfg)
        .build()
        .unwrap();
    let trust_resp = mobile_client
        .post(peer_b_new.endpoint().https_url("sync/trust"))
        .header(HEADER_APP_INSTANCE_ID, PEER_A_ID)
        .json(&trust_req)
        .send()
        .await
        .unwrap();
    assert_eq!(trust_resp.status(), reqwest::StatusCode::OK);
    let parsed_trust: TrustResponse = trust_resp.json().await.unwrap();
    let peer_b_sign_pub = decode_public_key(&key_b_new.sign_public_key_bytes()).unwrap();
    assert!(verify_pairing_response(
        &peer_b_sign_pub,
        &parsed_trust.pairing_response,
        &parsed_trust.signature
    ));
    assert_eq!(
        pinned_spki(&peer_b_new.secure_store, PEER_A_ID),
        Some(*rotated_mobile_tls.spki_sha256())
    );
    assert_eq!(
        peer_b_new
            .secure_store
            .peer_min_transport_version(PEER_A_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );

    peer_b_new.qr_token_service.stop();
    peer_a.stop().await;
    peer_b_new.stop().await;
}

#[tokio::test]
async fn server_tls_cert_rotation_with_existing_pairing_key_auto_heals_via_authenticated_bootstrap()
{
    const PEER_A_ID: &str = "pin-rotation-z-client";
    const PEER_B_ID: &str = "pin-rotation-a-server";

    let key_b = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let tls_b_new = Arc::new(TlsIdentity::generate());
    let db_b = Arc::new(Database::open_in_memory().unwrap());

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let peer_b_initial = Step6Peer::start_with_identity(
        PEER_B_ID,
        true,
        key_b.clone(),
        tls_b_old.clone(),
        Some(db_b.clone()),
    )
    .await;

    // Pair & ratchet both sides to Protocol v4 with tls_b_old.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &key_b.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_b_initial
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // Warm A's pinned peer TLS client pool with the old SPKI so we verify pool eviction on rotation.
    assert_eq!(
        peer_a
            .sync_client_api
            .heartbeat(None, PEER_B_ID, &peer_b_initial.endpoint())
            .await
            .unwrap(),
        Some(VersionRelation::EqualTo)
    );
    assert_eq!(peer_a.paste_client.peer_tls_pool_len(), 1);
    peer_b_initial.stop().await;

    // Peer B kept its SecureKeyPair & SQLite DB (CryptPublicKey + A's SPKI pin) but regenerated
    // only its own TLS certificate (tls_b_new).
    let peer_b_rotated = Step6Peer::start_with_identity(
        PEER_B_ID,
        true,
        key_b.clone(),
        tls_b_new.clone(),
        Some(db_b.clone()),
    )
    .await;
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_rotated.sync_info_for_peer(), None)
        .unwrap();

    // ForceResolve detects PinMismatch -> verifies anonymous TLS 1.3 identity -> runs ECDH
    // 2-Step bootstrap pinned to tls_b_new -> verifies serverMac -> atomically updates
    // PeerTransportSecurity, invalidates old TLS pool, and reconnects to CONNECTED + wss://.
    let state = peer_a.resolve_peer(PEER_B_ID, true).await;
    assert_eq!(state, sync_state::CONNECTED);
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .connect_state,
        sync_state::CONNECTED
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(PEER_B_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_new.spki_sha256())
    );
    // Pool holds only the single rotated `(PEER_B_ID, tls_b_new)` entry (old pool entry evicted).
    assert_eq!(peer_a.paste_client.peer_tls_pool_len(), 1);
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    peer_b_rotated.stop().await;
}

#[tokio::test]
async fn pin_mismatch_protects_against_ghost_ip_mitm_downgrade_and_auto_recovers_original_peer() {
    const PEER_A_ID: &str = "pin-sec-z-client";
    const PEER_B_ID: &str = "pin-sec-a-real";
    const PEER_GHOST_ID: &str = "pin-sec-ghost-c";
    const PEER_OTHER_ID: &str = "pin-sec-other-d";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let real_b = Step6Peer::start(PEER_B_ID, true).await;
    let ghost_c = Step6Peer::start(PEER_GHOST_ID, true).await;
    let downgrade_b = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        false, // TLS server claiming PEER_B_ID without Protocol v4 header
        Arc::new(SecureKeyPair::generate()),
        Arc::new(TlsIdentity::generate()),
        None,
        None,
    )
    .await
    .unwrap();
    let mitm_b = Step6Peer::start(PEER_B_ID, true).await;
    let plain_mitm_b = Step6Peer::start(PEER_B_ID, false).await;
    let other_d = Step6Peer::start(PEER_OTHER_ID, true).await;

    // Pair & ratchet A <-> real_b and A <-> other_d to Protocol v4.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &real_b
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &real_b.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    real_b
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_OTHER_ID,
            &other_d
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &other_d.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // 1. Ghost IP (different appInstanceId on B's old IP:port) -> stays DISCONNECTED,
    //    credentials untouched, never enters UNVERIFIED.
    let mut ghost_info = real_b.sync_info_for_peer();
    ghost_info.endpoint_info.port = i32::from(ghost_c.port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&ghost_info, None)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::DISCONNECTED
    );
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .connect_state,
        sync_state::DISCONNECTED
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );

    // 2. Downgraded TLS server (same appInstanceId, missing maxTransportVersion >= 4) -> stays
    //    DISCONNECTED, never enters UNVERIFIED.
    let mut downgrade_info = real_b.sync_info_for_peer();
    downgrade_info.endpoint_info.port = i32::from(downgrade_b.port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&downgrade_info, None)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::DISCONNECTED
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );

    // 3. SPKI collision: candidate SPKI already pinned to another paired peer (`other_d`) must be
    //    rejected before dialing.
    let collision_err = peer_a
        .sync_client_api
        .bootstrap_tls_pin_with_override(PEER_B_ID, &other_d.endpoint(), Some(other_d.spki()))
        .await
        .unwrap_err();
    assert_eq!(
        collision_err.error_code(),
        Some(StandardErrorCode::UNTRUSTED_IDENTITY.code())
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );

    // 4. Active MITM spoofing PEER_B_ID + DECRYPT_FAIL -> transitions to UNVERIFIED without
    //    deleting CryptPublicKey or weakening min_transport_version = 4.
    let mut mitm_info = real_b.sync_info_for_peer();
    mitm_info.endpoint_info.port = i32::from(mitm_b.port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&mitm_info, None)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_B_ID)
            .unwrap()
    );
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(PEER_B_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );

    // 5. Anti-downgrade checks across the entire re-verification chain for ratcheted PEER_B_ID:
    // 5a. Plaintext `/sync/syncInfo` (both targeted with unpinned-on-mismatch AND unhinted) rejected!
    assert!(
        peer_a
            .sync_client_api
            .sync_info_for_peer(&plain_mitm_b.endpoint(), Some(PEER_B_ID), true)
            .await
            .is_err()
    );
    let unhinted_plain_err = peer_a
        .sync_client_api
        .sync_info(&plain_mitm_b.endpoint())
        .await
        .unwrap_err();
    assert_eq!(
        unhinted_plain_err.error_code(),
        Some(StandardErrorCode::UNTRUSTED_IDENTITY.code())
    );

    // 5b. Plaintext `/sync/showPairingCode` (even with allow_unpinned_tls_on_pin_mismatch=true) rejected!
    assert!(
        peer_a
            .sync_client_api
            .show_pairing_code_for_peer(&plain_mitm_b.endpoint(), Some(PEER_B_ID), true)
            .await
            .is_err()
    );

    // 5c. Pairing v3 initiator refuses plaintext fallback for ratcheted PEER_B_ID!
    let plain_start = peer_a
        .pairing_service
        .start_pairing(PEER_B_ID, "Plaintext MITM", &plain_mitm_b.endpoint())
        .await;
    assert!(
        !matches!(plain_start, PairingV3StartResult::Started { .. }),
        "ratcheted peer must never start Pairing v3 over plaintext: {plain_start:?}"
    );

    // 5d. Pairing v3 QR initiator refuses QR URI missing TLS SPKI (`t`) for ratcheted PEER_B_ID!
    plain_mitm_b
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let plain_slot = wait_for_qr_slot(&plain_mitm_b.qr_token_service, None).await;
    let stripped_qr_uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: PEER_B_ID.to_owned(),
        port: plain_mitm_b.port,
        hosts: vec![LOOPBACK.to_owned()],
        qr_token_id: plain_slot.qr_token_id,
        qr_secret: (*plain_slot.secret).clone(),
        sign_key_fingerprint: key_fingerprint::sha256(
            &plain_mitm_b
                .secure_store
                .secure_key_pair()
                .sign_public_key_bytes(),
        ),
        tls_spki_sha256: None,
        device_name: None,
        platform: None,
    };
    assert_eq!(
        peer_a
            .pairing_service
            .pair_by_qr_uri(&stripped_qr_uri, &plain_mitm_b.endpoint())
            .await,
        PairingV3PinResult::Refused(PairingV3ErrorCode::PairingIdentityInvalid)
    );
    plain_mitm_b.qr_token_service.stop();

    // 5e. Acceptor-side Pairing v3 refuses unbound / plaintext `intent` and `qr/intent` from
    //     ratcheted PEER_B_ID!
    let mitm_keys = mitm_b.secure_store.secure_key_pair();
    let mut unbound_intent = PairingIntentV3 {
        protocol_version: 3,
        request_id: random_bytes(REQUEST_ID_SIZE),
        initiator_app_instance_id: PEER_B_ID.to_owned(),
        target_app_instance_id: PEER_A_ID.to_owned(),
        initiator_display_name: "MITM".to_owned(),
        initiator_sign_public_key: mitm_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: mitm_keys.crypt_public_key_bytes(),
        initiator_nonce: random_bytes(NONCE_SIZE),
        supported_ciphersuites: vec![Spake2PakeProvider::new().ciphersuite().to_owned()],
        signature: Vec::new(),
        initiator_tls_spki_sha256: None,
    };
    unbound_intent.signature = sign_data(
        &mitm_keys.sign.secret,
        &encode_intent_signature_payload(&unbound_intent),
    );
    assert_eq!(
        peer_a
            .pairing_service
            .handle_intent_with_tls(&unbound_intent, PEER_B_ID, Some(LOOPBACK), None, false)
            .await,
        Err(PairingV3ErrorCode::PairingIdentityInvalid)
    );
    assert_eq!(
        peer_a
            .pairing_service
            .handle_intent_with_tls(
                &unbound_intent,
                PEER_B_ID,
                Some(LOOPBACK),
                Some(mitm_b.spki()),
                true,
            )
            .await,
        Err(PairingV3ErrorCode::PairingIdentityInvalid)
    );

    peer_a
        .qr_token_service
        .start(&tokio::runtime::Handle::current());
    let slot_a = wait_for_qr_slot(&peer_a.qr_token_service, None).await;
    let mut unbound_qr_intent = PairingQrIntentV3 {
        protocol_version: 3,
        request_id: random_bytes(REQUEST_ID_SIZE),
        initiator_app_instance_id: PEER_B_ID.to_owned(),
        target_app_instance_id: PEER_A_ID.to_owned(),
        initiator_display_name: "MITM".to_owned(),
        initiator_sign_public_key: mitm_keys.sign_public_key_bytes(),
        initiator_crypt_public_key: mitm_keys.crypt_public_key_bytes(),
        initiator_nonce: random_bytes(NONCE_SIZE),
        supported_ciphersuites: vec![Spake2PakeProvider::new().ciphersuite().to_owned()],
        qr_token_id: slot_a.qr_token_id.to_vec(),
        signature: Vec::new(),
        initiator_tls_spki_sha256: None,
    };
    unbound_qr_intent.signature = sign_data(
        &mitm_keys.sign.secret,
        &encode_qr_intent_signature_payload(&unbound_qr_intent),
    );
    assert_eq!(
        peer_a
            .pairing_service
            .handle_qr_intent_with_tls(&unbound_qr_intent, PEER_B_ID, Some(LOOPBACK), None, false)
            .await,
        Err(PairingV3ErrorCode::PairingIdentityInvalid)
    );

    // 5f. Acceptor-side legacy QR `/sync/trust` without client TLS SPKI binding is rejected with
    //     401 UNTRUSTED_IDENTITY for ratcheted PEER_B_ID!
    let token_a = qr_code::decode(
        peer_a
            .qr_token_service
            .current_state()
            .payload
            .as_deref()
            .expect("active QR payload"),
    )
    .expect("valid QR sync info")
    .1;
    let legacy_pairing_req = PairingRequest {
        sign_public_key: mitm_keys.sign_public_key_bytes(),
        crypt_public_key: mitm_keys.crypt_public_key_bytes(),
        token: token_a,
        timestamp: crosspaste_core::time::now_epoch_millis(),
    };
    let legacy_trust = TrustRequest {
        signature: sign_pairing_request(&mitm_keys.sign.secret, &legacy_pairing_req),
        pairing_request: legacy_pairing_req,
        client_tls_spki_sha256: None,
        client_tls_spki_signature: None,
    };
    let plain_http = reqwest::Client::builder().no_proxy().build().unwrap();
    let legacy_trust_resp = plain_http
        .post(peer_a.endpoint().url("sync/trust"))
        .header(HEADER_APP_INSTANCE_ID, PEER_B_ID)
        .json(&legacy_trust)
        .send()
        .await
        .unwrap();
    assert_eq!(
        legacy_trust_resp.status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let fail: FailResponse = legacy_trust_resp.json().await.unwrap();
    assert_eq!(
        fail.error_code,
        StandardErrorCode::UNTRUSTED_IDENTITY.code()
    );
    peer_a.qr_token_service.stop();

    // 5g. Forged legacy discovery broadcast (pairingVersion = 2, maxTransportVersion = None) must
    //     never weaken min_transport_version or overwrite PeerTransportSecurity.
    let mut forged_discovery = mitm_b.sync_info_for_peer();
    forged_discovery.app_info.pairing_version = Some(2);
    forged_discovery.app_info.max_transport_version = None;
    peer_a.sync_manager.start();
    peer_a
        .sync_manager
        .refresh_from_discovery(forged_discovery, &[LOOPBACK.parse().unwrap()]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        peer_a
            .secure_store
            .peer_min_transport_version(PEER_B_ID)
            .unwrap(),
        MAX_TRANSPORT_VERSION
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );
    peer_a.sync_manager.stop();

    // 6. When user returns to authentic real_b (original SPKI), preserved credentials automatically
    //    reconnect from UNVERIFIED -> CONNECTED + wss:// with zero re-pairing!
    let mut back_home_info = real_b.sync_info_for_peer();
    back_home_info.endpoint_info.port = i32::from(real_b.port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&back_home_info, None)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    real_b.stop().await;
    ghost_c.stop().await;
    downgrade_b.stop().await;
    mitm_b.stop().await;
    plain_mitm_b.stop().await;
    other_d.stop().await;
}

#[tokio::test]
async fn unverified_pin_mismatch_recovers_original_pinned_peer_on_second_address_while_old_address_stays_online()
 {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    const PEER_A_ID: &str = "p4-dual-z-client";
    const PEER_B_ID: &str = "p4-dual-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;

    // Bind mismatched-cert server on 127.0.0.1:P and authentic real_b on [::1]:P (exact same port,
    // both simultaneously online) to simulate a dual-NIC / IP-move / MITM-on-old-IP scenario.
    let mut pair_opt = None;
    let mut last_err = None;
    for _ in 0..8 {
        let mitm = match Step6Peer::start_with_options(
            PEER_B_ID,
            true,
            true,
            Arc::new(SecureKeyPair::generate()),
            Arc::new(TlsIdentity::generate()),
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .await
        {
            Ok(server) => server,
            Err(err) => {
                last_err = Some(err);
                continue;
            }
        };
        let shared_port = mitm.port;
        match Step6Peer::start_with_options(
            PEER_B_ID,
            true,
            true,
            Arc::new(SecureKeyPair::generate()),
            Arc::new(TlsIdentity::generate()),
            None,
            Some(SocketAddr::new(
                IpAddr::V6(Ipv6Addr::LOCALHOST),
                shared_port,
            )),
        )
        .await
        {
            Ok(real_b) => {
                pair_opt = Some((mitm, real_b));
                break;
            }
            Err(err) => {
                last_err = Some(err);
                mitm.stop().await;
            }
        }
    }
    let (mitm_server, real_b) = pair_opt.unwrap_or_else(|| {
        panic!("failed to bind dual-address test servers on same port: {last_err:?}")
    });
    let shared_port = mitm_server.port;
    assert_eq!(shared_port, real_b.port);

    // Pair & ratchet authentic A <-> real_b to Protocol v4.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &real_b
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &real_b.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    real_b
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // Step 1: Only the mismatched old IP (127.0.0.1) is known -> ForceResolve enters UNVERIFIED
    // while preserving CryptPublicKey + pinned real_b SPKI.
    let mut initial_info = real_b.sync_info_for_peer();
    initial_info.endpoint_info.port = i32::from(shared_port);
    initial_info.endpoint_info.host_info_list = vec![HostInfo {
        network_prefix_length: 8,
        host_address: LOOPBACK.to_owned(),
        last_seen: 100,
    }];
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&initial_info, None)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    let unverified_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(unverified_row.connect_state, sync_state::UNVERIFIED);
    assert_eq!(
        unverified_row.connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_B_ID)
            .unwrap()
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );

    // Step 2: Authentic peer B appears on a second IP (::1) on the same port while
    // connect_host_address still points to the live mismatched old IP (127.0.0.1).
    let mut merged_info = initial_info.clone();
    merged_info.endpoint_info.host_info_list = vec![
        HostInfo {
            network_prefix_length: 8,
            host_address: LOOPBACK.to_owned(),
            last_seen: 100,
        },
        HostInfo {
            network_prefix_length: 128,
            host_address: "::1".to_owned(),
            last_seen: 200,
        },
    ];
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&merged_info, None)
        .unwrap();

    // Confirm the old address is genuinely still online with the mismatched cert.
    let old_probe = peer_a
        .telnet_helper
        .probe_unpinned_tls_identity(LOOPBACK, shared_port, SLOW_TIMEOUT)
        .await
        .expect("old mismatched IP must still answer anonymous TLS 1.3 telnet");
    assert_eq!(
        old_probe.telnet_result.peer_app_instance_id.as_deref(),
        Some(PEER_B_ID)
    );
    assert_eq!(old_probe.observed_server_spki, mitm_server.spki());

    // Step 3: Regular background poll (Resolve) from UNVERIFIED must probe remaining candidates
    // with the strict original SPKI pin FIRST and auto-recover directly to CONNECTED + wss:// on ::1.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    let recovered_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(recovered_row.connect_state, sync_state::CONNECTED);
    assert_eq!(recovered_row.connect_host_address.as_deref(), Some("::1"));
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(real_b.spki())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    mitm_server.stop().await;
    real_b.stop().await;
}

#[tokio::test]
async fn discovery_hint_pin_mismatch_recovers_port_changed_peer_without_unauthenticated_db_write() {
    use crate::sync::sync_event::DiscoveryHint;

    const PEER_A_ID: &str = "p4-disc-z-client";
    const PEER_B_ID: &str = "p4-disc-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let keys_b = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let tls_b_rotated = Arc::new(TlsIdentity::generate());
    let peer_b_old =
        Step6Peer::start_with_identity(PEER_B_ID, true, keys_b.clone(), tls_b_old.clone(), None)
            .await;
    let stale_port = peer_b_old.port;

    // Pair & ratchet A <-> B on `stale_port`, then stop B_old so the stored port is dead.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &keys_b.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    let stored_stale = peer_b_old.sync_info_for_peer();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&stored_stale, None)
        .unwrap();
    peer_b_old.stop().await;

    // Subcase A: Peer B rotates its TLS cert (keeping its ECDH key) AND moves to a brand new port
    // delivered ONLY via an mDNS DiscoveryHint (SQLite still points at `stale_port`).
    let peer_b_rotated = Step6Peer::start_with_identity(
        PEER_B_ID,
        true,
        keys_b.clone(),
        tls_b_rotated.clone(),
        None,
    )
    .await;
    let rotated_port = peer_b_rotated.port;
    assert_ne!(rotated_port, stale_port);
    peer_b_rotated
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    let recorded = peer_a
        .sync_resolver
        .refresh_discovered_peer(DiscoveryHint::mdns(
            PEER_B_ID.to_owned(),
            rotated_port,
            vec![LOOPBACK.parse().unwrap()],
        ))
        .await;
    assert!(
        recorded,
        "discovery hint hitting SPKI pin mismatch must be recorded provisionally"
    );
    // Unauthenticated discovery hint must NOT overwrite SQLite before verification succeeds.
    let before_resolve = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(before_resolve.port, i32::from(stale_port));
    assert_eq!(before_resolve.connect_state, sync_state::DISCONNECTED);

    // Refresh (ForceResolve) checks stored pinned candidates first, then auto-heals via ECDH
    // cert rotation on the provisional discovered port and persists the verified port to SQLite.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::CONNECTED
    );
    let after_rotation = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(after_rotation.connect_state, sync_state::CONNECTED);
    assert_eq!(after_rotation.port, i32::from(rotated_port));
    assert_eq!(
        after_rotation.connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_rotated.spki_sha256())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    // Subcase B: Peer B wipes/reinstalls (new ECDH key + new TLS cert) AND changes port again;
    // the new port arrives ONLY via a DiscoveryHint. It must stay provisional (SQLite port
    // untouched) through UNVERIFIED until Pairing v3 completes and authenticates.
    peer_b_rotated.stop().await;
    wait_until(|| !peer_a.ws_sessions.is_connected(PEER_B_ID)).await;
    let mut disconnected_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    disconnected_row.connect_state = sync_state::DISCONNECTED;
    peer_a
        .sync_runtime_dao
        .update_connect_info(&disconnected_row)
        .unwrap();

    let peer_b_reinstalled = Step6Peer::start(PEER_B_ID, true).await;
    let reinstalled_port = peer_b_reinstalled.port;
    assert_ne!(reinstalled_port, rotated_port);
    let tls_b_reinstalled = peer_b_reinstalled.spki();

    let recorded_reinstall = peer_a
        .sync_resolver
        .refresh_discovered_peer(DiscoveryHint::mdns(
            PEER_B_ID.to_owned(),
            reinstalled_port,
            vec![LOOPBACK.parse().unwrap()],
        ))
        .await;
    assert!(recorded_reinstall);
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .port,
        i32::from(rotated_port),
        "provisional discovery hint must not overwrite stored port before verification"
    );

    // ForceResolve enters UNVERIFIED while keeping SQLite `port` and existing v4 credentials
    // completely intact until re-pairing succeeds.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    let unverified_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(unverified_row.connect_state, sync_state::UNVERIFIED);
    assert_eq!(
        unverified_row.port,
        i32::from(rotated_port),
        "DECRYPT_FAIL on provisional discovery hint must keep SQLite port unchanged"
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_rotated.spki_sha256())
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_B_ID)
            .unwrap()
    );
    let provisional_target = peer_a
        .sync_manager
        .provisional_unverified_endpoint(PEER_B_ID)
        .expect("provisional UNVERIFIED endpoint must be exposed for re-verification");
    assert_eq!(
        provisional_target,
        HostAndPort::new(LOOPBACK, reinstalled_port)
    );

    // Background polling stays UNVERIFIED and keeps SQLite untouched.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::UNVERIFIED
    );
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .port,
        i32::from(rotated_port)
    );

    // User re-verifies via Pairing v3 PIN against the provisional target, then post-pairing
    // Resolve authenticates, persists `reinstalled_port` to SQLite, and connects over wss://.
    peer_b_reinstalled
        .pairing_service
        .acceptance_window()
        .open(WindowOpenSource::Local, 60_000);
    let started = peer_a
        .pairing_service
        .start_pairing(PEER_B_ID, "Peer B Reinstalled", &provisional_target)
        .await;
    let session_id = match started {
        PairingV3StartResult::Started { session_id, .. } => session_id,
        other => panic!("expected Pairing v3 Started against provisional target, got {other:?}"),
    };
    let pin = peer_b_reinstalled
        .pairing_service
        .session_store()
        .subscribe_ui_sessions()
        .borrow()
        .first()
        .and_then(|s| s.pin.as_ref().map(|p| p.to_string()))
        .expect("acceptor must display a 6-digit PIN");
    assert_eq!(
        peer_a
            .pairing_service
            .submit_pin(&session_id, &pin, &provisional_target)
            .await,
        PairingV3PinResult::Paired {
            peer_app_instance_id: PEER_B_ID.to_owned(),
        }
    );

    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    let re_paired_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(re_paired_row.connect_state, sync_state::CONNECTED);
    assert_eq!(re_paired_row.port, i32::from(reinstalled_port));
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(tls_b_reinstalled)
    );
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        None
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    peer_b_reinstalled.stop().await;
}

#[tokio::test]
async fn pin_mismatch_prefers_authenticated_cert_rotation_over_earlier_decrypt_fail_in_discovery_and_unverified()
 {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    const PEER_A_ID: &str = "p4-prio-z-client";
    const PEER_B_ID: &str = "p4-prio-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let real_b_keys = Arc::new(SecureKeyPair::generate());
    let tls_b_initial = Arc::new(TlsIdentity::generate());
    let tls_b_rot1 = Arc::new(TlsIdentity::generate());
    let tls_b_rot2 = Arc::new(TlsIdentity::generate());

    // Bind mismatched DECRYPT_FAIL server on 127.0.0.1:P and authentic cert-rotated real_b on
    // [::1]:P on the exact same port.
    let mut pair_opt = None;
    let mut last_err = None;
    for _ in 0..8 {
        let mitm = match Step6Peer::start_with_options(
            PEER_B_ID,
            true,
            true,
            Arc::new(SecureKeyPair::generate()),
            Arc::new(TlsIdentity::generate()),
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .await
        {
            Ok(server) => server,
            Err(err) => {
                last_err = Some(err);
                continue;
            }
        };
        let shared_port = mitm.port;
        match Step6Peer::start_with_options(
            PEER_B_ID,
            true,
            true,
            real_b_keys.clone(),
            tls_b_rot1.clone(),
            None,
            Some(SocketAddr::new(
                IpAddr::V6(Ipv6Addr::LOCALHOST),
                shared_port,
            )),
        )
        .await
        {
            Ok(real_b) => {
                pair_opt = Some((mitm, real_b));
                break;
            }
            Err(err) => {
                last_err = Some(err);
                mitm.stop().await;
            }
        }
    }
    let (mitm_server, real_b_rot1) = pair_opt.unwrap_or_else(|| {
        panic!("failed to bind dual-address test servers on same port: {last_err:?}")
    });
    let shared_port = mitm_server.port;
    assert_eq!(shared_port, real_b_rot1.port);

    // Pair & ratchet A <-> B using `tls_b_initial` (mismatched with BOTH 127.0.0.1 and ::1) and
    // `real_b_keys`.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &real_b_keys.crypt_public_key_bytes(),
            tls_b_initial.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    real_b_rot1
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // Part 1: From DISCONNECTED discovery, rank 127.0.0.1 (DECRYPT_FAIL) ahead of ::1 (rotated
    // real peer). Recovery must NOT return early on 127.0.0.1's DECRYPT_FAIL; it must continue
    // scanning and complete ECDH-authenticated cert rotation on ::1.
    let mut dual_info = real_b_rot1.sync_info_for_peer();
    dual_info.endpoint_info.port = i32::from(shared_port);
    dual_info.endpoint_info.host_info_list = vec![
        HostInfo {
            network_prefix_length: 8,
            host_address: LOOPBACK.to_owned(),
            last_seen: 200,
        },
        HostInfo {
            network_prefix_length: 128,
            host_address: "::1".to_owned(),
            last_seen: 100,
        },
    ];
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&dual_info, None)
        .unwrap();

    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::CONNECTED
    );
    let healed_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(healed_row.connect_state, sync_state::CONNECTED);
    assert_eq!(healed_row.connect_host_address.as_deref(), Some("::1"));
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_rot1.spki_sha256())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    // Part 2: Stop ::1 so only 127.0.0.1 (DECRYPT_FAIL) is online -> peer_a enters UNVERIFIED on
    // 127.0.0.1 while preserving `tls_b_rot1` and `real_b_keys`.
    real_b_rot1.stop().await;
    wait_until(|| !peer_a.ws_sessions.is_connected(PEER_B_ID)).await;
    let mut disc_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    disc_row.connect_state = sync_state::DISCONNECTED;
    peer_a
        .sync_runtime_dao
        .update_connect_info(&disc_row)
        .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    let unverified_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(unverified_row.connect_state, sync_state::UNVERIFIED);
    assert_eq!(
        unverified_row.connect_host_address.as_deref(),
        Some(LOOPBACK)
    );

    // Bring real_b back on [::1]:shared_port with a SECOND rotated cert (`tls_b_rot2`, still
    // holding `real_b_keys`) while 127.0.0.1 stays online returning DECRYPT_FAIL.
    let real_b_rot2 = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        real_b_keys.clone(),
        tls_b_rot2.clone(),
        None,
        Some(SocketAddr::new(
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            shared_port,
        )),
    )
    .await
    .expect("re-bind [::1] on shared_port for second rotation");
    real_b_rot2
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // Background UNVERIFIED poll must check alternate pin-mismatched candidates for ECDH cert
    // rotation and auto-heal directly to CONNECTED + wss:// on ::1.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    let healed_from_unverified = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(healed_from_unverified.connect_state, sync_state::CONNECTED);
    assert_eq!(
        healed_from_unverified.connect_host_address.as_deref(),
        Some("::1")
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_rot2.spki_sha256())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    mitm_server.stop().await;
    real_b_rot2.stop().await;
}

#[tokio::test]
async fn pin_rotation_on_discovery_port_retains_candidate_across_transient_first_heartbeat_failure()
{
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::sync::sync_event::DiscoveryHint;

    const PEER_A_ID: &str = "p4-retry-z-client";
    const PEER_B_ID: &str = "p4-retry-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let keys_b = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let tls_b_rotated = Arc::new(TlsIdentity::generate());
    let peer_b_old =
        Step6Peer::start_with_identity(PEER_B_ID, true, keys_b.clone(), tls_b_old.clone(), None)
            .await;
    let stale_port = peer_b_old.port;

    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &keys_b.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_old.sync_info_for_peer(), None)
        .unwrap();
    peer_b_old.stop().await;

    // Peer B rotates its TLS cert and binds a new port supplied ONLY via a DiscoveryHint.
    // Inject a transient 503 failure on the very first post-rotation heartbeat.
    let fail_first_heartbeat = Arc::new(AtomicBool::new(true));
    let peer_b_rotated = Step6Peer::start_with_router_options(
        PEER_B_ID,
        true,
        true,
        keys_b.clone(),
        tls_b_rotated.clone(),
        None,
        None,
        Some(fail_first_heartbeat.clone()),
    )
    .await
    .unwrap();
    let rotated_port = peer_b_rotated.port;
    assert_ne!(rotated_port, stale_port);
    peer_b_rotated
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    assert!(
        peer_a
            .sync_resolver
            .refresh_discovered_peer(DiscoveryHint::mdns(
                PEER_B_ID.to_owned(),
                rotated_port,
                vec![LOOPBACK.parse().unwrap()],
            ))
            .await
    );

    // First resolve: rotates TLS SPKI pin via ECDH bootstrap, then hits the injected transient
    // 503 on the initial heartbeat and remains DISCONNECTED (SQLite still points at `stale_port`).
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::DISCONNECTED
    );
    assert!(
        !fail_first_heartbeat.load(Ordering::SeqCst),
        "injected first heartbeat failure must have been exercised"
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_rotated.spki_sha256())
    );
    let after_transient_failure = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(after_transient_failure.port, i32::from(stale_port));
    assert_eq!(
        after_transient_failure.connect_state,
        sync_state::DISCONNECTED
    );

    // Subsequent poll with ZERO new DiscoveryHints must still retain the provisional discovered
    // endpoint, probe it with the newly rotated pin, persist `rotated_port`, and connect wss://.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    let recovered = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.connect_state, sync_state::CONNECTED);
    assert_eq!(recovered.port, i32::from(rotated_port));
    assert_eq!(recovered.connect_host_address.as_deref(), Some(LOOPBACK));
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    peer_b_rotated.stop().await;
}

#[tokio::test]
async fn cli_initiate_by_address_prefers_explicit_target_over_provisional_unverified_endpoint() {
    use crate::cli::pairing::{CliPairingService, InitiateOutcome, SubmitOutcome};
    use crate::config::{ConfigManager, JsonConfigStore};
    use crate::sync::sync_event::DiscoveryHint;

    const PEER_A_ID: &str = "p4-cli-z-client";
    const PEER_B_ID: &str = "p4-cli-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let peer_b_old = Step6Peer::start(PEER_B_ID, true).await;
    let stale_port = peer_b_old.port;

    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &peer_b_old
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_b_old.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_old.sync_info_for_peer(), None)
        .unwrap();
    peer_b_old.stop().await;

    // Two distinct reinstalled servers both claim PEER_B_ID and return DECRYPT_FAIL:
    // - `peer_b_provisional` (port A) arrives via discovery and caches a provisional UNVERIFIED endpoint.
    // - `peer_b_explicit` (port B) is explicitly targeted by the user via `--address`.
    let peer_b_provisional = Step6Peer::start(PEER_B_ID, true).await;
    let peer_b_explicit = Step6Peer::start(PEER_B_ID, true).await;
    assert_ne!(peer_b_provisional.port, peer_b_explicit.port);
    let explicit_spki = peer_b_explicit.spki();

    peer_a.sync_manager.start();
    wait_until(|| peer_a.sync_manager.get_sync_handler(PEER_B_ID).is_some()).await;

    assert!(
        peer_a
            .sync_resolver
            .refresh_discovered_peer(DiscoveryHint::mdns(
                PEER_B_ID.to_owned(),
                peer_b_provisional.port,
                vec![LOOPBACK.parse().unwrap()],
            ))
            .await
    );
    assert!(peer_a.sync_manager.refresh_one(PEER_B_ID).await);
    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_some_and(|row| row.connect_state == sync_state::UNVERIFIED)
            && peer_a
                .sync_manager
                .provisional_unverified_endpoint(PEER_B_ID)
                == Some(HostAndPort::new(LOOPBACK, peer_b_provisional.port))
    })
    .await;
    assert_eq!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap()
            .port,
        i32::from(stale_port)
    );

    let config_manager = Arc::new(ConfigManager::new(
        Arc::new(JsonConfigStore::for_user_dir(peer_a._temp_dir.path())),
        AppConfig::default(),
    ));
    let cli_pairing = CliPairingService::new(
        peer_a.id.clone(),
        config_manager,
        None,
        peer_a.pairing_service.clone(),
        peer_a.sync_client_api.clone(),
        peer_a.sync_manager.clone(),
    );

    // Explicit `--address` targeting `peer_b_explicit` MUST dial `peer_b_explicit`, NOT the
    // cached provisional endpoint (`peer_b_provisional`).
    let session_dto = match cli_pairing
        .initiate_by_address(&format!("{LOOPBACK}:{}", peer_b_explicit.port))
        .await
    {
        InitiateOutcome::Started(dto) => dto,
        InitiateOutcome::InvalidRequest(msg)
        | InitiateOutcome::DeviceNotFound(msg)
        | InitiateOutcome::AlreadyPaired(msg)
        | InitiateOutcome::UnsupportedPeer(msg)
        | InitiateOutcome::NotDiscoverable(msg)
        | InitiateOutcome::Unavailable(msg) => {
            panic!("expected CLI initiate_by_address Started, got error: {msg}");
        }
    };
    assert!(
        peer_b_provisional
            .pairing_service
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .is_empty(),
        "provisional endpoint A must NOT receive pairing intent when --address B was specified"
    );
    let explicit_pin = peer_b_explicit
        .pairing_service
        .session_store()
        .subscribe_ui_sessions()
        .borrow()
        .first()
        .and_then(|s| s.pin.as_ref().map(|p| p.to_string()))
        .expect("explicit target B must display the pairing PIN");

    match cli_pairing
        .submit(&session_dto.session_id, &explicit_pin)
        .await
    {
        SubmitOutcome::Completed(result) => {
            assert!(
                result.paired,
                "CLI PIN submit against explicit target B must succeed: {}",
                result.message
            );
        }
        SubmitOutcome::SessionNotFound => {
            panic!("expected CLI submit Completed, got SessionNotFound")
        }
        SubmitOutcome::InvalidCode => panic!("expected CLI submit Completed, got InvalidCode"),
    }

    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_some_and(|row| {
                row.connect_state == sync_state::CONNECTED
                    && row.port == i32::from(peer_b_explicit.port)
            })
            && peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(explicit_spki)
    );
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        None
    );

    peer_a.sync_manager.stop();
    peer_a.stop().await;
    peer_b_provisional.stop().await;
    peer_b_explicit.stop().await;
}

/// Regression test for P1-2 (part 1): an unauthenticated inbound `GET /sync/telnet` header
/// pointing at an attacker-controlled TLS endpoint returning `DECRYPT_FAIL` must NEVER move an
/// offline Protocol v4 peer into `UNVERIFIED` or hijack `provisional_unverified_targets`, while a
/// legitimate rotated peer carrying the real ECDH key can still recover via ECDH rotation.
#[tokio::test]
async fn unauthenticated_telnet_header_cannot_hijack_offline_v4_peer_but_allows_ecdh_rotation() {
    use crosspaste_core::net::sync_info_header;

    use crate::sync::sync_event::DiscoveryHint;

    const PEER_A_ID: &str = "p4-telnet-z-client";
    const PEER_B_ID: &str = "p4-telnet-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let keys_b = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let peer_b_old =
        Step6Peer::start_with_identity(PEER_B_ID, true, keys_b.clone(), tls_b_old.clone(), None)
            .await;
    let stale_port = peer_b_old.port;

    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &keys_b.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_old.sync_info_for_peer(), None)
        .unwrap();
    peer_b_old.stop().await;

    // Attacker claims PEER_B_ID with fresh keys/cert (returns DECRYPT_FAIL on bootstrap).
    let attacker_b = Step6Peer::start(PEER_B_ID, true).await;
    assert_ne!(attacker_b.port, stale_port);

    peer_a.sync_manager.start();
    wait_until(|| peer_a.sync_manager.get_sync_handler(PEER_B_ID).is_some()).await;

    // 1. Send a forged unauthenticated HTTP `GET /sync/telnet` carrying attacker_b's SyncInfo,
    //    and wait for the background discovery probe to finish executing before asserting state.
    let encoded_attacker = sync_info_header::encode(&attacker_b.sync_info_for_peer()).unwrap();
    let plain_http = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = plain_http
        .get(peer_a.endpoint().url("sync/telnet"))
        .header(HEADER_APP_INSTANCE_ID, PEER_B_ID)
        .header(sync_info_header::HEADER, encoded_attacker)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    // Wait until the discovery loop has picked up and finished probing `attacker_b`.
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_until(|| !peer_a.sync_resolver.is_discovery_in_flight(PEER_B_ID)).await;

    // Direct TelnetHeader hint (on a distinct attacker port) must also return false (never
    // cached as a provisional pin mismatch).
    let attacker_b_2 = Step6Peer::start(PEER_B_ID, true).await;
    assert!(
        !peer_a
            .sync_resolver
            .refresh_discovered_peer(DiscoveryHint::telnet_header(
                PEER_B_ID.to_owned(),
                attacker_b_2.port,
                vec![LOOPBACK.parse().unwrap()],
            ))
            .await
    );
    attacker_b_2.stop().await;

    // ForceResolve must remain DISCONNECTED, with zero provisional target hijack and intact DB/pin.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::DISCONNECTED
    );
    let row_after_attack = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(row_after_attack.connect_state, sync_state::DISCONNECTED);
    assert_eq!(row_after_attack.port, i32::from(stale_port));
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        None
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_old.spki_sha256())
    );

    // 2. Contrast: legitimate peer_b with the real shared ECDH key and a rotated TLS cert on a new
    //    port sending `GET /sync/telnet` still self-heals via ECDH-authenticated `Rotated`.
    let tls_b_rotated = Arc::new(TlsIdentity::generate());
    let peer_b_rotated = Step6Peer::start_with_identity(
        PEER_B_ID,
        true,
        keys_b.clone(),
        tls_b_rotated.clone(),
        None,
    )
    .await;
    let rotated_port = peer_b_rotated.port;
    assert_ne!(rotated_port, stale_port);
    assert_ne!(rotated_port, attacker_b.port);
    peer_b_rotated
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    let encoded_rotated = sync_info_header::encode(&peer_b_rotated.sync_info_for_peer()).unwrap();
    let resp = plain_http
        .get(peer_a.endpoint().url("sync/telnet"))
        .header(HEADER_APP_INSTANCE_ID, PEER_B_ID)
        .header(sync_info_header::HEADER, encoded_rotated)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_some_and(|row| {
                row.connect_state == sync_state::CONNECTED && row.port == i32::from(rotated_port)
            })
            && pinned_spki(&peer_a.secure_store, PEER_B_ID) == Some(*tls_b_rotated.spki_sha256())
    })
    .await;
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        None
    );

    peer_a.sync_manager.stop();
    peer_a.stop().await;
    attacker_b.stop().await;
    peer_b_rotated.stop().await;
}

/// Regression test for P2-2: a single-address `UNVERIFIED` ratcheted Protocol v4 peer must
/// self-heal via ECDH certificate rotation on `current_target` once old keys are restored:
/// 1. When keys are restored under the SAME certificate, Refresh (`ForceResolve`) rotates the pin.
/// 2. When a transient MITM leaves and the real rotated peer returns with a DIFFERENT certificate
///    on the same address, even a background poll (`Resolve`) auto-heals to `CONNECTED`.
#[tokio::test]
async fn single_address_unverified_v4_peer_auto_heals_via_ecdh_rotation_on_refresh_and_poll() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    const PEER_A_ID: &str = "p4-heal-z-client";
    const PEER_B_ID: &str = "p4-heal-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let keys_b = Arc::new(SecureKeyPair::generate());
    let tls_b_orig = Arc::new(TlsIdentity::generate());
    let peer_b_orig = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        keys_b.clone(),
        tls_b_orig.clone(),
        None,
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
    )
    .await
    .unwrap();
    let fixed_port = peer_b_orig.port;
    let fixed_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), fixed_port);

    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &keys_b.crypt_public_key_bytes(),
            tls_b_orig.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    let mut single_addr_info = peer_b_orig.sync_info_for_peer();
    single_addr_info.endpoint_info.port = i32::from(fixed_port);
    single_addr_info.endpoint_info.host_info_list = vec![HostInfo {
        network_prefix_length: 8,
        host_address: LOOPBACK.to_owned(),
        last_seen: 100,
    }];
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&single_addr_info, None)
        .unwrap();
    peer_b_orig.stop().await;

    // Subcase 1: Wiped peer on the exact same address/port with `tls_b_wiped` puts A into UNVERIFIED.
    let tls_b_wiped = Arc::new(TlsIdentity::generate());
    let peer_b_wiped = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        Arc::new(SecureKeyPair::generate()),
        tls_b_wiped.clone(),
        None,
        Some(fixed_addr),
    )
    .await
    .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    // Background poll with unchanged wiped peer stays UNVERIFIED.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::UNVERIFIED
    );
    peer_b_wiped.stop().await;

    // Peer B restores its old `keys_b` backup while keeping the SAME TLS certificate `tls_b_wiped`.
    let peer_b_restored_same_cert = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        keys_b.clone(),
        tls_b_wiped.clone(),
        None,
        Some(fixed_addr),
    )
    .await
    .unwrap();
    peer_b_restored_same_cert
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    // Refresh (`ForceResolve`) retries ECDH rotation on `current_target` and heals to CONNECTED!
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::CONNECTED
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_wiped.spki_sha256())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;
    peer_b_restored_same_cert.stop().await;
    wait_until(|| !peer_a.ws_sessions.is_connected(PEER_B_ID)).await;

    // Subcase 2: Transient MITM injects DECRYPT_FAIL on the same address/port -> UNVERIFIED, then
    // disappears and the authentic peer with a DIFFERENT rotated cert `tls_b_new` takes its place.
    // A regular background poll (`Resolve`, force_resolve = false) detects the SPKI change and
    // auto-heals to CONNECTED without needing manual Refresh!
    let mut disconnected = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    disconnected.connect_state = sync_state::DISCONNECTED;
    peer_a
        .sync_runtime_dao
        .update_connect_info(&disconnected)
        .unwrap();

    let tls_mitm = Arc::new(TlsIdentity::generate());
    let mitm_server = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        Arc::new(SecureKeyPair::generate()),
        tls_mitm.clone(),
        None,
        Some(fixed_addr),
    )
    .await
    .unwrap();
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, true).await,
        sync_state::UNVERIFIED
    );
    mitm_server.stop().await;

    let tls_b_new = Arc::new(TlsIdentity::generate());
    let peer_b_rotated = Step6Peer::start_with_options(
        PEER_B_ID,
        true,
        true,
        keys_b.clone(),
        tls_b_new.clone(),
        None,
        Some(fixed_addr),
    )
    .await
    .unwrap();
    peer_b_rotated
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();

    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_B_ID),
        Some(*tls_b_new.spki_sha256())
    );
    wait_until(|| {
        peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.stop().await;
    peer_b_rotated.stop().await;
}

/// Regression test for P1-1: unauthenticated manual add spoofing a paired `appInstanceId` must
/// never overwrite a Protocol v4 peer's persisted endpoint/metadata or disrupt its live session,
/// and must never revoke a legacy v3 peer's `CryptPublicKey` on `DECRYPT_FAIL`.
#[tokio::test]
async fn unauthenticated_manual_add_spoofing_paired_id_preserves_v4_endpoint_and_v3_key() {
    use crate::sync::sync_manager::{ManualPairedOutcome, ManualPairedTargetMode};

    const PEER_A_ID: &str = "p4-spoof-z-client";
    const PEER_V4_ID: &str = "p4-spoof-v4-peer";
    const PEER_V3_ID: &str = "p4-spoof-v3-peer";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let real_v4 = Step6Peer::start(PEER_V4_ID, true).await;
    let spoof_v4 = Step6Peer::start(PEER_V4_ID, true).await;
    let real_v3 = Step6Peer::start(PEER_V3_ID, false).await;
    let spoof_v3 = Step6Peer::start(PEER_V3_ID, false).await;

    // 1. Pair & connect A <-> real_v4 (Protocol v4 mTLS).
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_V4_ID,
            &real_v4
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &real_v4.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    real_v4
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&real_v4.sync_info_for_peer(), None)
        .unwrap();

    // 2. Pair A <-> real_v3 (legacy plaintext v3, min_transport_version = 3).
    peer_a
        .secure_store
        .save_crypt_public_key(
            PEER_V3_ID,
            &real_v3
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    real_v3
        .secure_store
        .save_crypt_public_key(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&real_v3.sync_info_for_peer(), None)
        .unwrap();

    peer_a.sync_manager.start();
    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_V4_ID)
            .unwrap()
            .is_some_and(|row| row.connect_state == sync_state::CONNECTED)
            && peer_a
                .sync_runtime_dao
                .get_sync_runtime_info(PEER_V3_ID)
                .unwrap()
                .is_some_and(|row| row.connect_state == sync_state::CONNECTED)
            && peer_a.ws_sessions.is_connected(PEER_V4_ID)
    })
    .await;

    let v4_before = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V4_ID)
        .unwrap()
        .unwrap();
    let v3_before = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V3_ID)
        .unwrap()
        .unwrap();

    // 3. Spoofed manual add against CONNECTED v4 peer must fail auth without touching DB or WS.
    let mut forged_v4_info = spoof_v4.sync_info_for_peer();
    forged_v4_info.endpoint_info.device_name = "PoisonedV4".into();
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &forged_v4_info,
                &spoof_v4.endpoint(),
                ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        ManualPairedOutcome::AuthenticationFailed
    );
    let v4_after = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V4_ID)
        .unwrap()
        .unwrap();
    assert_eq!(v4_after.port, v4_before.port);
    assert_eq!(v4_after.device_name, v4_before.device_name);
    assert_eq!(v4_after.connect_state, sync_state::CONNECTED);
    assert_eq!(
        pinned_spki(&peer_a.secure_store, PEER_V4_ID),
        Some(real_v4.spki())
    );
    assert!(peer_a.ws_sessions.is_connected(PEER_V4_ID));
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_V4_ID),
        None
    );

    // 4. Spoofed manual add against DISCONNECTED v3 peer returning DECRYPT_FAIL must NEVER delete
    //    `CryptPublicKey` or overwrite persisted endpoint/metadata — under BOTH AddOrReconnect
    //    and ExplicitRepair!
    real_v3.stop().await;
    peer_a.sync_manager.refresh(&[PEER_V3_ID.to_owned()]).await;
    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_V3_ID)
            .unwrap()
            .is_some_and(|row| row.connect_state == sync_state::DISCONNECTED)
    })
    .await;

    let mut forged_v3_info = spoof_v3.sync_info_for_peer();
    forged_v3_info.endpoint_info.device_name = "PoisonedV3".into();
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &forged_v3_info,
                &spoof_v3.endpoint(),
                ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        ManualPairedOutcome::AuthenticationFailed
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_V3_ID)
            .unwrap(),
        "AddOrReconnect against spoofed v3 peer must never revoke CryptPublicKey"
    );
    let v3_after_add = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V3_ID)
        .unwrap()
        .unwrap();
    assert_eq!(v3_after_add.port, v3_before.port);
    assert_eq!(v3_after_add.device_name, v3_before.device_name);
    assert_eq!(v3_after_add.connect_state, sync_state::DISCONNECTED);

    // Even under ExplicitRepair, staging provisional target and polling UNVERIFIED must still
    // preserve SQLite port/deviceName AND CryptPublicKey without revoking the key on DECRYPT_FAIL.
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &forged_v3_info,
                &spoof_v3.endpoint(),
                ManualPairedTargetMode::ExplicitRepair,
            )
            .await,
        ManualPairedOutcome::ProvisionalRepairReady
    );
    assert_eq!(
        peer_a.resolve_peer(PEER_V3_ID, false).await,
        sync_state::UNVERIFIED
    );
    assert!(
        peer_a
            .secure_store
            .exist_crypt_public_key(PEER_V3_ID)
            .unwrap(),
        "ExplicitRepair provisional v3 poll must never revoke CryptPublicKey"
    );
    let v3_after_repair = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V3_ID)
        .unwrap()
        .unwrap();
    assert_eq!(v3_after_repair.port, v3_before.port);
    assert_eq!(v3_after_repair.device_name, v3_before.device_name);

    peer_a.sync_manager.stop();
    peer_a.stop().await;
    real_v4.stop().await;
    spoof_v4.stop().await;
    spoof_v3.stop().await;
}

/// Regression test for Codex P1 #2: when `SecureStore` holds a paired key without a
/// `SyncRuntimeInfo` row (e.g. pairing completed without nearby discovery or a
/// `crosspaste-sync-info` header), an authenticated manual add must recreate the runtime row and
/// connect, while an unauthenticated spoof must still be rejected without inserting any row.
#[tokio::test]
async fn manual_add_recovers_missing_runtime_row_for_authenticated_paired_key_and_rejects_spoof() {
    use crate::sync::sync_manager::{ManualPairedOutcome, ManualPairedTargetMode};

    const PEER_A_ID: &str = "p4-orphan-z-client";
    const PEER_B_ID: &str = "p4-orphan-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let real_b = Step6Peer::start(PEER_B_ID, true).await;
    let spoof_b = Step6Peer::start(PEER_B_ID, true).await;

    // Seed pairing keys + pins WITHOUT inserting a SyncRuntimeInfo row on peer_a.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &real_b
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &real_b.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    real_b
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    assert!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_none()
    );

    // 1. Spoofed server must fail authentication and NEVER insert a row.
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &spoof_b.sync_info_for_peer(),
                &spoof_b.endpoint(),
                ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        ManualPairedOutcome::AuthenticationFailed
    );
    assert!(
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_none()
    );

    // 2. Authentic real_b proves key possession over pinned mTLS and recreates the row as CONNECTED.
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &real_b.sync_info_for_peer(),
                &real_b.endpoint(),
                ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        ManualPairedOutcome::AuthenticatedConnected
    );
    let recovered = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .expect("authenticated manual add must recreate missing SyncRuntimeInfo row");
    assert_eq!(recovered.connect_state, sync_state::CONNECTED);
    assert_eq!(recovered.port, i32::from(real_b.port));
    assert_eq!(recovered.connect_host_address.as_deref(), Some(LOOPBACK));

    // 3. Legacy v3 orphaned key with tampered unauthenticated initial SyncInfo (e.g. forged
    //    `platform = ChromeExtension` and `device_name`): endpoint proof succeeds, so the row is
    //    recreated with ONLY the verified endpoint + neutral placeholder metadata — NEVER the
    //    tampered unauthenticated fields.
    const PEER_V3_ORPHAN_ID: &str = "v3-orphan-a-server";
    let real_v3 = Step6Peer::start(PEER_V3_ORPHAN_ID, false).await;
    peer_a
        .secure_store
        .save_crypt_public_key(
            PEER_V3_ORPHAN_ID,
            &real_v3
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    real_v3
        .secure_store
        .save_crypt_public_key(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    let mut tampered_v3_sync_info = real_v3.sync_info_for_peer();
    tampered_v3_sync_info.app_info.app_version = "9.9.9-evil".into();
    tampered_v3_sync_info.app_info.user_name = "evil-user".into();
    tampered_v3_sync_info.endpoint_info.device_id = "forged-device-id".into();
    tampered_v3_sync_info.endpoint_info.device_name = "TamperedName".into();
    tampered_v3_sync_info.endpoint_info.platform = Platform {
        name: Platform::CHROME_EXTENSION.to_owned(),
        arch: "wasm".into(),
        bit_mode: 32,
        version: "0".into(),
    };

    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &tampered_v3_sync_info,
                &real_v3.endpoint(),
                ManualPairedTargetMode::AddOrReconnect,
            )
            .await,
        ManualPairedOutcome::AuthenticatedConnected
    );
    let recovered_v3 = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_V3_ORPHAN_ID)
        .unwrap()
        .expect("verified v3 manual add must recreate missing SyncRuntimeInfo row");
    assert_eq!(recovered_v3.connect_state, sync_state::CONNECTED);
    assert_eq!(recovered_v3.port, i32::from(real_v3.port));
    assert_eq!(recovered_v3.connect_host_address.as_deref(), Some(LOOPBACK));
    assert_eq!(recovered_v3.platform.name, Platform::UNKNOWN_OS);
    assert!(!recovered_v3.platform.is_extension());
    assert_eq!(recovered_v3.device_name, PEER_V3_ORPHAN_ID);
    assert_eq!(recovered_v3.device_id, "Unknown");
    assert!(recovered_v3.app_version.is_empty());
    assert!(recovered_v3.user_name.is_empty());

    peer_a.stop().await;
    real_b.stop().await;
    spoof_b.stop().await;
    real_v3.stop().await;
}

/// Regression test for Codex P1 #3: when Peer B unilaterally removes Peer A (deleting Peer A's
/// pairing key/pin while keeping Peer B's own TLS certificate), Peer A's pinned `/sync/telnet`
/// probe still succeeds. Explicit `pair --address` must detect `DECRYPT_FAIL` via pinned
/// bootstrap challenge, stage a provisional target without mutating SQLite/keys, remain
/// `UNVERIFIED` across polling, and complete Pairing v3 cleanly.
#[tokio::test]
async fn unilateral_unpair_keeping_same_tls_cert_recovers_via_explicit_pair_by_address() {
    use crate::cli::pairing::{CliPairingService, InitiateOutcome, SubmitOutcome};
    use crate::config::{ConfigManager, JsonConfigStore};

    const PEER_A_ID: &str = "p4-unilat-z-client";
    const PEER_B_ID: &str = "p4-unilat-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let peer_b = Step6Peer::start(PEER_B_ID, true).await;

    // Pair & connect A <-> B initially (v4 mTLS), then B removes A while keeping B's TLS cert.
    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &peer_b
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_b.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b.sync_info_for_peer(), None)
        .unwrap();
    // Peer B intentionally has NO pairing key/pin for Peer A (simulating unilateral `remove_device`
    // while Peer A was offline and Peer B retained its own `TlsIdentity`).
    peer_a.sync_manager.start();
    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_some_and(|row| row.connect_state == sync_state::DISCONNECTED)
    })
    .await;

    let config_manager = Arc::new(ConfigManager::new(
        Arc::new(JsonConfigStore::for_user_dir(peer_a._temp_dir.path())),
        AppConfig::default(),
    ));
    let cli_pairing = CliPairingService::new(
        peer_a.id.clone(),
        config_manager,
        None,
        peer_a.pairing_service.clone(),
        peer_a.sync_client_api.clone(),
        peer_a.sync_manager.clone(),
    );

    let session_dto = match cli_pairing
        .initiate_by_address(&format!("{LOOPBACK}:{}", peer_b.port))
        .await
    {
        InitiateOutcome::Started(dto) => dto,
        InitiateOutcome::InvalidRequest(msg)
        | InitiateOutcome::DeviceNotFound(msg)
        | InitiateOutcome::AlreadyPaired(msg)
        | InitiateOutcome::UnsupportedPeer(msg)
        | InitiateOutcome::NotDiscoverable(msg)
        | InitiateOutcome::Unavailable(msg) => {
            panic!("expected explicit pair --address Started after unilateral unpair, got: {msg}");
        }
    };

    // Polling while awaiting PIN entry must keep UNVERIFIED and preserve the provisional target.
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::UNVERIFIED
    );
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        Some(HostAndPort::new(LOOPBACK, peer_b.port))
    );

    let (pin, _) = peer_b
        .displayed_pin_for(PEER_A_ID)
        .expect("Peer B must display 6-digit PIN");
    match cli_pairing.submit(&session_dto.session_id, &pin).await {
        SubmitOutcome::Completed(res) => {
            assert!(res.paired, "expected re-pair success: {}", res.message);
        }
        SubmitOutcome::SessionNotFound => panic!("unexpected SessionNotFound"),
        SubmitOutcome::InvalidCode => panic!("unexpected InvalidCode"),
    }

    wait_until(|| {
        peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .is_some_and(|row| {
                row.connect_state == sync_state::CONNECTED && row.port == i32::from(peer_b.port)
            })
            && peer_a.ws_sessions.is_connected(PEER_B_ID)
            && peer_a.ws_sessions.is_session_tls(PEER_B_ID) == Some(true)
    })
    .await;

    peer_a.sync_manager.stop();
    peer_a.stop().await;
    peer_b.stop().await;
}

/// Regression test for Codex P1 #1: a legacy Kotlin-like v3 peer that supports authenticated
/// `/ws/sync` and `/sync/heartbeat` (but has NO `/sync/heartbeat/proof/{nonce}` HTTP endpoint)
/// must still recover from `UNVERIFIED` -> `CONNECTED` + `ws://` after re-pairing updates its
/// key on a provisional target.
#[tokio::test]
async fn legacy_v3_provisional_target_without_http_proof_route_recovers_via_ws_proof() {
    use crate::net::ws::ws_routing;
    use crate::sync::sync_manager::{ManualPairedOutcome, ManualPairedTargetMode};

    const PEER_A_ID: &str = "v3-kotlin-z-client";
    const PEER_B_ID: &str = "v3-kotlin-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let old_keys_b = Arc::new(SecureKeyPair::generate());
    let new_keys_b = Arc::new(SecureKeyPair::generate());

    // Seed legacy v3 pairing on peer_a pointing at a dead old port (min_transport_version = 3).
    peer_a
        .secure_store
        .save_crypt_public_key(PEER_B_ID, &old_keys_b.crypt_public_key_bytes())
        .unwrap();
    let dead_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut old_info = peer_a.sync_info_for_peer();
    old_info.app_info.app_instance_id = PEER_B_ID.to_owned();
    old_info.app_info.max_transport_version = None;
    old_info.endpoint_info.device_id = format!("dev-{PEER_B_ID}");
    old_info.endpoint_info.port = i32::from(dead_port);
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&old_info, None)
        .unwrap();

    // Build a Kotlin-like v3 server: plaintext HTTP `/sync/telnet`, `/sync/heartbeat`,
    // `/sync/heartbeat/syncInfo`, and `/ws/sync` — intentionally WITHOUT `/sync/heartbeat/proof/*`.
    let db_b = Arc::new(Database::open_in_memory().unwrap());
    let store_b = Arc::new(SecureStore::with_tls_identity(
        new_keys_b.clone(),
        Arc::new(TlsIdentity::generate()),
        Arc::new(SqlSecureDao::new(db_b)),
    ));
    let mut app_b = create_app_info(PEER_B_ID.to_owned());
    app_b.max_transport_version = None;
    let ws_b = WsClientConnector::new(app_b.clone(), store_b.clone(), Arc::default());
    let kotlin_routes = Router::new()
        .route(
            "/sync/telnet",
            get(|| async {
                let mut resp = crate::net::response::success_json(crate::net::sync_api::VERSION);
                resp.headers_mut().insert(
                    HEADER_APP_INSTANCE_ID,
                    axum::http::HeaderValue::from_static(PEER_B_ID),
                );
                resp
            }),
        )
        .route(
            "/sync/heartbeat",
            get(|| async { crate::net::response::success_json(crate::net::sync_api::VERSION) }),
        )
        .route(
            "/sync/heartbeat/syncInfo",
            post(|| async { crate::net::response::success_json(crate::net::sync_api::VERSION) }),
        )
        .merge(ws_routing(ws_b.clone()))
        .layer(axum::middleware::from_fn_with_state(
            store_b.clone(),
            crate::net::plugin::server_encryption::server_encryption,
        ));
    let (port_tx_b, _port_rx_b) = watch::channel(0u16);
    let server_b = PasteServer::new(0, kotlin_routes, port_tx_b);
    let new_port = server_b.start().await.unwrap();

    let mut new_info = old_info.clone();
    new_info.endpoint_info.port = i32::from(new_port);
    let new_target = HostAndPort::new(LOOPBACK, new_port);

    // 1. ExplicitRepair stages new_target provisionally (B doesn't know A yet, old keys mismatch).
    assert_eq!(
        peer_a
            .sync_manager
            .reconcile_paired_manual_endpoint(
                &new_info,
                &new_target,
                ManualPairedTargetMode::ExplicitRepair,
            )
            .await,
        ManualPairedOutcome::ProvisionalRepairReady
    );
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        Some(new_target.clone())
    );

    // 2. Simulate Pairing v3 completing on both sides (saving new shared v3 keys, no TLS pin).
    peer_a
        .secure_store
        .save_crypt_public_key(PEER_B_ID, &new_keys_b.crypt_public_key_bytes())
        .unwrap();
    store_b
        .save_crypt_public_key(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();

    // 3. `resolve_unverified` must prove the provisional target via `/ws/sync` (even with 404 on
    //    `/sync/heartbeat/proof/{nonce}`), persist `new_port`, and transition to CONNECTED + ws://!
    assert_eq!(
        peer_a.resolve_peer(PEER_B_ID, false).await,
        sync_state::CONNECTED
    );
    let row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(row.connect_state, sync_state::CONNECTED);
    assert_eq!(row.port, i32::from(new_port));
    assert_eq!(
        peer_a
            .sync_manager
            .provisional_unverified_endpoint(PEER_B_ID),
        None
    );
    wait_until(|| peer_a.ws_sessions.is_connected(PEER_B_ID)).await;

    ws_b.sessions().stop().await;
    server_b.stop().await;
    peer_a.stop().await;
}

/// Regression test for Codex P1 #4: a delayed `TelnetHeader` cert-rotation probe must use its
/// pre-probe `SyncRuntimeInfo` snapshot as the DAO CAS baseline so it cannot overwrite a newer
/// endpoint written concurrently while the probe was in flight.
#[tokio::test]
async fn delayed_telnet_rotation_probe_does_not_overwrite_newer_endpoint() {
    use tokio::sync::Notify;

    use crate::sync::sync_event::DiscoveryHint;

    const PEER_A_ID: &str = "p4-cas-z-client";
    const PEER_B_ID: &str = "p4-cas-a-server";

    let peer_a = Step6Peer::start(PEER_A_ID, true).await;
    let keys_b = Arc::new(SecureKeyPair::generate());
    let tls_b_old = Arc::new(TlsIdentity::generate());
    let tls_b_rotated = Arc::new(TlsIdentity::generate());
    let peer_b_old =
        Step6Peer::start_with_identity(PEER_B_ID, true, keys_b.clone(), tls_b_old.clone(), None)
            .await;
    let stale_port = peer_b_old.port;

    peer_a
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_B_ID,
            &keys_b.crypt_public_key_bytes(),
            tls_b_old.spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    peer_a
        .sync_runtime_dao
        .insert_or_update_sync_info(&peer_b_old.sync_info_for_peer(), None)
        .unwrap();
    peer_b_old.stop().await;

    // Build a rotated Peer B whose `/sync/tls/bootstrap/confirm` pauses until we concurrently
    // write a newer endpoint into peer_a's SQLite table.
    let probe_entered = Arc::new(Notify::new());
    let release_probe = Arc::new(Notify::new());
    let mut peer_b_rotated = Step6Peer::start_with_identity(
        PEER_B_ID,
        true,
        keys_b.clone(),
        tls_b_rotated.clone(),
        None,
    )
    .await;
    peer_b_rotated
        .secure_store
        .save_crypt_public_key_with_tls_pin(
            PEER_A_ID,
            &peer_a
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
            &peer_a.spki(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    // Wrap peer_b_rotated's server with a gate on `/sync/tls/bootstrap/confirm`.
    peer_b_rotated.server.take().unwrap().stop().await;
    let gated_router = {
        let sync_routing = Arc::new(SyncRouting {
            app_info: peer_b_rotated.app_info.clone(),
            network_interface_service: Arc::new(NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery: true,
                    network_interfaces: Vec::new(),
                },
                Box::new(|| {
                    vec![NetworkInterfaceInfo {
                        name: "lo-cas".into(),
                        network_prefix_length: 8,
                        host_address: LOOPBACK.into(),
                        is_likely_virtual: false,
                        kind: Default::default(),
                    }]
                }),
            )),
            secure_store: peer_b_rotated.secure_store.clone(),
            sync_info_factory: Arc::new(SyncInfoFactory::new(
                peer_b_rotated.app_info.clone(),
                EndpointInfoFactory::new(
                    watch::channel(0u16).1,
                    crate::platform_utils::platform().clone(),
                ),
            )),
            sync_manager: peer_b_rotated.sync_manager.clone(),
            control_challenge_store: Default::default(),
            enable_remote_show_pairing_code: true,
            config_manager: None,
            acceptance_window: peer_b_rotated.pairing_service.acceptance_window().clone(),
            show_pairing_code_tx: None,
            qr_token_service: None,
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: Some(peer_b_rotated.pairing_service.clone()),
            nearby_devices: None,
        });
        let db_tmp = peer_b_rotated.sync_runtime_dao.database().clone();
        let paths_tmp = Arc::new(UserDataPathProvider::new(
            peer_b_rotated._temp_dir.path().to_path_buf(),
        ));
        let paste_dao_tmp = Arc::new(SqlPasteDao::new(
            peer_b_rotated.app_info.clone(),
            db_tmp,
            paths_tmp.clone(),
        ));
        let pull = Arc::new(PullRouting::new(
            PEER_B_ID.to_owned(),
            paste_dao_tmp.clone(),
            peer_b_rotated.sync_manager.clone(),
            PasteSyncConfig::default(),
        ));
        let paste = Arc::new(PasteRouting::new(
            PEER_B_ID.to_owned(),
            peer_b_rotated.sync_manager.clone(),
            paste_dao_tmp.clone(),
            8,
            Arc::new(PushSessionManager::new(
                paste_dao_tmp,
                paths_tmp,
                peer_b_rotated.secure_store.secure_key_pair().clone(),
                &AppConfig::default(),
            )),
        ));
        server_module(
            peer_b_rotated.pairing_service.clone(),
            peer_b_rotated.secure_store.clone(),
            sync_routing,
            pull,
            paste,
            peer_b_rotated.ws_connector.clone(),
        )
        .layer(axum::middleware::from_fn({
            let entered = probe_entered.clone();
            let release = release_probe.clone();
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    if req.uri().path() == TLS_BOOTSTRAP_CONFIRM_PATH {
                        entered.notify_one();
                        release.notified().await;
                    }
                    next.run(req).await
                }
            }
        }))
    };
    let (port_tx, _port_rx) = watch::channel(0u16);
    let gated_server = PasteServer::new(0, gated_router, port_tx)
        .with_tls(peer_b_rotated.secure_store.clone())
        .unwrap();
    let rotated_port = gated_server.start().await.unwrap();
    assert_ne!(rotated_port, stale_port);

    let newer_port = 32123i32;
    let refreshing = peer_a
        .sync_resolver
        .refresh_discovered_peer(DiscoveryHint::telnet_header(
            PEER_B_ID.to_owned(),
            rotated_port,
            vec![LOOPBACK.parse().unwrap()],
        ));
    let concurrent_update = async {
        probe_entered.notified().await;
        let mut row = peer_a
            .sync_runtime_dao
            .get_sync_runtime_info(PEER_B_ID)
            .unwrap()
            .unwrap();
        row.port = newer_port;
        row.connect_state = sync_state::CONNECTED;
        row.connect_host_address = Some(LOOPBACK.to_owned());
        peer_a.sync_runtime_dao.update_connect_info(&row).unwrap();
        release_probe.notify_one();
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(refreshing, concurrent_update);
    })
    .await
    .unwrap();

    // The newer endpoint written while the telnet rotation probe was in flight MUST be preserved!
    let final_row = peer_a
        .sync_runtime_dao
        .get_sync_runtime_info(PEER_B_ID)
        .unwrap()
        .unwrap();
    assert_eq!(final_row.port, newer_port);
    assert_eq!(final_row.connect_state, sync_state::CONNECTED);

    gated_server.stop().await;
    peer_a.stop().await;
}
