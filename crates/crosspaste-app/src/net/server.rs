//! Ports of Kotlin `DefaultServerModule.installModules` ([`server_module`]) and
//! `PasteServer` / `DesktopPasteServer` ([`PasteServer`]).
//!
//! Pairing v3, sync liveness, paste transfers, and authenticated WebSockets.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::net::plugin::server_encryption::server_encryption;
use crate::net::routing::pairing_v3::pairing_v3_routing_with_sync;
use crate::net::routing::paste::{PasteRouting, paste_routing};
use crate::net::routing::pull::{PullRouting, pull_routing};
use crate::net::routing::sync::{SyncRouting, sync_routing};
use crate::net::ws::{WsClientConnector, ws_routing};
use crate::pairing::lock;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::secure::SecureStore;

/// How long `stop` waits for in-flight requests before dropping them (Ktor's default stop
/// grace period plus timeout).
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// Local TCP socket address that accepted a connection, attached to request extensions by
/// [`PasteServer`] so `/sync/syncInfo` can identify which local interface a hostname-dialed
/// request arrived on (Kotlin `#5386`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAddr(pub SocketAddr);

/// Handle attached to request extensions by [`PasteServer`] so a route handler can wait until
/// the HTTP transport has actually written and flushed its response bytes (or closed/dropped)
/// before running post-response side effects (such as `trust_peer_from_pairing`, Kotlin `#5385`).
#[derive(Clone)]
pub struct ResponseFlushHandle {
    state: Arc<FlushTrackState>,
}

impl std::fmt::Debug for ResponseFlushHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponseFlushHandle")
            .finish_non_exhaustive()
    }
}

struct FlushTrackState {
    waiter_count: AtomicUsize,
    inner: Mutex<FlushTrackInner>,
}

struct FlushTrackInner {
    bytes_written: u64,
    waiters: Vec<(u64, oneshot::Sender<()>)>,
}

impl ResponseFlushHandle {
    fn new() -> Self {
        Self {
            state: Arc::new(FlushTrackState {
                waiter_count: AtomicUsize::new(0),
                inner: Mutex::new(FlushTrackInner {
                    bytes_written: 0,
                    waiters: Vec::new(),
                }),
            }),
        }
    }

    /// Registers a one-shot notification that fires once at least one byte is written after this
    /// call and the underlying transport completes `poll_flush` (or immediately on drop if the
    /// transport closes/errors first).
    pub fn wait_for_response_flush(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let mut inner = lock(&self.state.inner);
        let baseline = inner.bytes_written;
        inner.waiters.push((baseline, tx));
        self.state
            .waiter_count
            .store(inner.waiters.len(), Ordering::Release);
        rx
    }

    fn record_bytes_written(&self, n: usize) {
        if n == 0 || self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut inner = lock(&self.state.inner);
        inner.bytes_written = inner.bytes_written.saturating_add(n as u64);
    }

    fn notify_flushed(&self) {
        if self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let ready = {
            let mut inner = lock(&self.state.inner);
            let written = inner.bytes_written;
            let mut still_pending = Vec::new();
            let mut ready = Vec::new();
            for (baseline, tx) in inner.waiters.drain(..) {
                if written > baseline {
                    ready.push(tx);
                } else {
                    still_pending.push((baseline, tx));
                }
            }
            inner.waiters = still_pending;
            self.state
                .waiter_count
                .store(inner.waiters.len(), Ordering::Release);
            ready
        };
        for tx in ready {
            let _ = tx.send(());
        }
    }

    fn close(&self) {
        if self.state.waiter_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut inner = lock(&self.state.inner);
        inner.waiters.clear();
        self.state.waiter_count.store(0, Ordering::Release);
    }
}

struct TrackedIo<S> {
    inner: S,
    flush_handle: ResponseFlushHandle,
}

impl<S> TrackedIo<S> {
    fn new(inner: S, flush_handle: ResponseFlushHandle) -> Self {
        Self {
            inner,
            flush_handle,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TrackedIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TrackedIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = poll {
            self.flush_handle.record_bytes_written(n);
        }
        poll
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        if let Poll::Ready(Ok(n)) = poll {
            self.flush_handle.record_bytes_written(n);
        }
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.inner).poll_flush(cx);
        if let Poll::Ready(Ok(())) = poll {
            self.flush_handle.notify_flushed();
        }
        poll
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl<S> Drop for TrackedIo<S> {
    fn drop(&mut self) {
        self.flush_handle.close();
    }
}

#[derive(Clone, Debug)]
struct TrackedConnInfo {
    remote: SocketAddr,
    local: Option<SocketAddr>,
    flush_handle: ResponseFlushHandle,
}

struct TrackedListener(TcpListener);

impl Listener for TrackedListener {
    type Io = TrackedIo<TcpStream>;
    type Addr = TrackedConnInfo;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok((stream, remote)) => {
                    let local = stream.local_addr().ok();
                    let flush_handle = ResponseFlushHandle::new();
                    let io = TrackedIo::new(stream, flush_handle.clone());
                    return (
                        io,
                        TrackedConnInfo {
                            remote,
                            local,
                            flush_handle,
                        },
                    );
                }
                Err(e) => {
                    tracing::debug!("paste server accept error: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        let local = self.0.local_addr()?;
        Ok(TrackedConnInfo {
            remote: local,
            local: Some(local),
            flush_handle: ResponseFlushHandle::new(),
        })
    }
}

impl Connected<IncomingStream<'_, TrackedListener>> for TrackedConnInfo {
    fn connect_info(stream: IncomingStream<'_, TrackedListener>) -> Self {
        stream.remote_addr().clone()
    }
}
/// Every route the paste server serves, behind the body encryption (Kotlin's
/// `ServerEncryptPlugin` and `ServerDecryptPlugin`, installed for every route).
pub fn server_module(
    pairing_protocol_v3_service: Arc<PairingProtocolV3Service>,
    secure_store: Arc<SecureStore>,
    sync: Arc<SyncRouting>,
    pull: Arc<PullRouting>,
    paste: Arc<PasteRouting>,
    ws_connector: WsClientConnector,
) -> Router {
    let version_coordinator = sync
        .version_coordinator
        .clone()
        .unwrap_or_else(|| Arc::new(PairingVersionCoordinator::new()));
    Router::new()
        .merge(sync_routing(sync.clone()))
        .merge(pairing_v3_routing_with_sync(
            pairing_protocol_v3_service,
            version_coordinator,
            Some(sync),
        ))
        .merge(pull_routing(pull))
        .merge(paste_routing(paste))
        .merge(ws_routing(ws_connector))
        .layer(middleware::from_fn_with_state(
            secure_store,
            server_encryption,
        ))
        .layer(middleware::from_fn(attach_connection_info))
        .layer(middleware::from_fn(log_request))
}

async fn attach_connection_info(mut request: Request, next: Next) -> Response {
    if let Some(ConnectInfo(info)) = request
        .extensions()
        .get::<ConnectInfo<TrackedConnInfo>>()
        .cloned()
    {
        request.extensions_mut().insert(ConnectInfo(info.remote));
        if let Some(local) = info.local {
            request.extensions_mut().insert(LocalAddr(local));
        }
        request.extensions_mut().insert(info.flush_handle);
    }
    next.run(request).await
}

async fn log_request(request: Request, next: Next) -> Response {
    tracing::debug!(
        "Received request: {} {} {:?}",
        request.method(),
        request.uri(),
        request.headers().get(axum::http::header::CONTENT_TYPE)
    );
    next.run(request).await
}

struct Running {
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

pub struct PasteServer {
    configured_port: i32,
    router: Router,
    /// Kotlin `portFlow`: the bound port, published once the server listens.
    port: watch::Sender<u16>,
    running: Mutex<Option<Running>>,
}

impl PasteServer {
    pub fn new(configured_port: i32, router: Router, port: watch::Sender<u16>) -> Self {
        Self {
            configured_port,
            router,
            port,
            running: Mutex::default(),
        }
    }

    /// Binds every IPv4 interface on the configured port, or on a random port when that one
    /// is taken, and serves in the background. Returns the bound port.
    pub async fn start(&self) -> io::Result<u16> {
        let configured_port = u16::try_from(self.configured_port).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid server port {}", self.configured_port),
            )
        })?;
        let listener = match bind(configured_port).await {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                tracing::warn!("Port {configured_port} is already in use, retrying on random port");
                bind(0).await?
            }
            result => result?,
        };
        let port = listener.local_addr()?.port();
        self.port.send_replace(port);
        let (shutdown, shutdown_signal) = oneshot::channel();
        let service = self
            .router
            .clone()
            .into_make_service_with_connect_info::<TrackedConnInfo>();
        let task = tokio::spawn(async move {
            let served = axum::serve(TrackedListener(listener), service)
                .with_graceful_shutdown(async {
                    let _ = shutdown_signal.await;
                })
                .await;
            if let Err(e) = served {
                tracing::error!("paste server failed: {e}");
            }
        });
        let previous = lock(&self.running).replace(Running { shutdown, task });
        debug_assert!(previous.is_none(), "the paste server was started twice");
        tracing::info!("Server started at port {port}");
        Ok(port)
    }

    /// Stops accepting connections and waits briefly for in-flight requests.
    pub async fn stop(&self) {
        let Some(mut running) = lock(&self.running).take() else {
            return;
        };
        let _ = running.shutdown.send(());
        if tokio::time::timeout(STOP_TIMEOUT, &mut running.task)
            .await
            .is_err()
        {
            running.task.abort();
        }
        tracing::info!("Server stopped");
    }
}

async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
}

#[cfg(test)]
mod tests {
    use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};
    use crosspaste_core::exception::StandardErrorCode;
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};
    use serde_json::{Value, json};

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::pairing_v3::PairingV3ClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::protocol_service::PairingV3PinResult;
    use crate::pairing::protocol_service::PairingV3StartResult;
    use crate::pairing::test_support::{Options, service};

    const ACCEPTOR_ID: &str = "acceptor-app";
    const INITIATOR_ID: &str = "initiator-app";

    /// A plain client that, like `PasteClient`, ignores any proxy configured on this machine.
    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    fn http_transport(app_instance_id: &str) -> Arc<PairingV3ClientApi> {
        Arc::new(PairingV3ClientApi::new(Arc::new(PasteClient::new(
            app_instance_id.into(),
            Arc::new(SecureStore::in_memory()),
        ))))
    }

    /// An acceptor behind a running paste server on a random port.
    struct Acceptor {
        server: PasteServer,
        service: Arc<PairingProtocolV3Service>,
        secure_io: Arc<crosspaste_storage::secure::SqlSecureDao>,
        sync_runtime_info_dao: Arc<crosspaste_storage::sync::SqlSyncRuntimeInfoDao>,
        to: HostAndPort,
    }

    async fn acceptor() -> Acceptor {
        let (service, secure_io, key_pair) =
            service(ACCEPTOR_ID, Options::default(), http_transport(ACCEPTOR_ID));
        let secure_store = Arc::new(SecureStore::new(key_pair, secure_io.clone()));
        let sync = crate::net::routing::sync::test_support::fixture_with_pairing(
            ACCEPTOR_ID,
            secure_store.clone(),
            true,
            true,
            service.acceptance_window().clone(),
        );
        let paths = Arc::new(crosspaste_storage::path::UserDataPathProvider::new(
            "unused".into(),
        ));
        let paste_dao = Arc::new(crosspaste_storage::paste::SqlPasteDao::new(
            sync.routing.app_info.clone(),
            Arc::new(crosspaste_storage::Database::open_in_memory().unwrap()),
            paths.clone(),
        ));
        let pull = Arc::new(PullRouting::new(
            ACCEPTOR_ID.into(),
            paste_dao.clone(),
            sync.routing.sync_manager.clone(),
            crate::config::PasteSyncConfig::default(),
        ));
        let paste = Arc::new(PasteRouting::new(
            ACCEPTOR_ID.into(),
            sync.routing.sync_manager.clone(),
            paste_dao.clone(),
            8,
            Arc::new(crate::sync::push_session_manager::PushSessionManager::new(
                paste_dao,
                paths,
                secure_store.secure_key_pair().clone(),
                &crate::config::AppConfig::default(),
            )),
        ));
        let ws_connector = WsClientConnector::new(
            sync.routing.app_info.clone(),
            secure_store.clone(),
            Arc::default(),
        );
        let sync_runtime_info_dao = sync.sync_runtime_info_dao.clone();
        let server = PasteServer::new(
            0,
            server_module(
                service.clone(),
                secure_store,
                sync.routing,
                pull,
                paste,
                ws_connector,
            ),
            sync.port,
        );
        let port = server.start().await.unwrap();
        Acceptor {
            server,
            service,
            secure_io,
            sync_runtime_info_dao,
            to: HostAndPort::new("127.0.0.1", port),
        }
    }

    impl Acceptor {
        fn displayed_pin(&self) -> String {
            let cards = self.service.session_store().subscribe_ui_sessions();
            let card = cards.borrow().iter().find_map(|card| card.pin.clone());
            card.expect("no PIN on screen")
        }

        /// Posts `body` as is, with the caller header when given.
        async fn post(
            &self,
            endpoint: &str,
            caller: Option<&str>,
            content_type: &str,
            body: String,
        ) -> (u16, String) {
            let mut request = http()
                .post(self.to.url(&format!("sync/pairing/v3/{endpoint}")))
                .header("content-type", content_type)
                .body(body);
            if let Some(caller) = caller {
                request = request.header("appInstanceId", caller);
            }
            let response = request.send().await.unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        }

        async fn post_json(&self, endpoint: &str, body: &Value) -> (u16, String) {
            self.post(
                endpoint,
                Some(INITIATOR_ID),
                "application/json",
                body.to_string(),
            )
            .await
        }
    }

    /// What a refused request receives.
    fn fail(code: StandardErrorCode) -> (u16, String) {
        let body = FailResponse {
            error_code: code.code(),
            message: code.name().into(),
        };
        (400, serde_json::to_string(&body).unwrap())
    }

    fn signed_intent() -> PairingIntentV3 {
        let mut engine = PairingV3InitiatorEngine::new(
            INITIATOR_ID.into(),
            Arc::new(SecureKeyPair::generate()),
            Arc::new(Spake2PakeProvider::new()),
        );
        engine.create_intent(ACCEPTOR_ID, "Phone").unwrap()
    }

    #[tokio::test]
    async fn initiator_pairs_with_the_acceptor_over_http() {
        let acceptor = acceptor().await;
        let (initiator, initiator_io, _) = service(
            INITIATOR_ID,
            Options::default(),
            http_transport(INITIATOR_ID),
        );

        let started = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        let PairingV3StartResult::Started { session_id, .. } = started else {
            panic!("not started: {started:?}");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;

        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );
        assert!(
            acceptor
                .secure_io
                .exist_crypt_public_key(INITIATOR_ID)
                .unwrap()
        );
        assert!(initiator_io.exist_crypt_public_key(ACCEPTOR_ID).unwrap());
    }

    /// Kotlin `PairingV3UiController.startPairing`: the initiator first asks the acceptor to show
    /// its pairing code, which opens the window its intent needs.
    #[tokio::test]
    async fn show_pairing_code_opens_the_window_for_the_initiator() {
        let acceptor = acceptor().await;
        acceptor.service.acceptance_window().close();
        let (initiator, _, _) = service(
            INITIATOR_ID,
            Options::default(),
            http_transport(INITIATOR_ID),
        );

        let refused = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        assert_eq!(
            refused,
            PairingV3StartResult::Refused(
                crosspaste_core::dto::pairing_v3::PairingV3ErrorCode::PairingDisabled
            )
        );

        let shown = http()
            .get(acceptor.to.url("sync/showPairingCode"))
            .header("appInstanceId", INITIATOR_ID)
            .send()
            .await
            .unwrap();
        assert_eq!(shown.status(), 200);
        let started = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await;
        let PairingV3StartResult::Started { session_id, .. } = started else {
            panic!("not started: {started:?}");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;
        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );
    }

    #[tokio::test]
    async fn unknown_intent_fields_are_ignored() {
        let acceptor = acceptor().await;
        let mut intent = serde_json::to_value(signed_intent()).unwrap();
        intent["fieldFromTheFuture"] = json!({"nested": [1, 2]});

        let (status, body) = acceptor.post_json("intent", &intent).await;
        assert_eq!(status, 200, "{body}");
        let offer: PairingOfferV3 = serde_json::from_str(&body).unwrap();
        assert_eq!(offer.initiator_app_instance_id, INITIATOR_ID);
    }

    #[tokio::test]
    async fn refusals_carry_the_pairing_error_code() {
        let acceptor = acceptor().await;
        acceptor.service.acceptance_window().close();
        let intent = serde_json::to_value(signed_intent()).unwrap();
        assert_eq!(
            acceptor.post_json("intent", &intent).await,
            fail(StandardErrorCode::PAIRING_DISABLED)
        );
    }

    #[tokio::test]
    async fn malformed_requests_are_refused_per_endpoint() {
        let acceptor = acceptor().await;
        let cases = [
            ("intent", StandardErrorCode::PAIRING_IDENTITY_INVALID),
            ("proof", StandardErrorCode::PAIRING_PROOF_INVALID),
            ("commit", StandardErrorCode::PAIRING_PROOF_INVALID),
            ("cancel", StandardErrorCode::PAIRING_SESSION_NOT_FOUND),
        ];
        for (endpoint, code) in cases {
            let caller = Some(INITIATOR_ID);
            let broken = acceptor
                .post(endpoint, caller, "application/json", "{".into())
                .await;
            assert_eq!(broken, fail(code), "{endpoint}");
            let not_json = acceptor
                .post(endpoint, caller, "text/plain", "{}".into())
                .await;
            assert_eq!(not_json, fail(code), "{endpoint}");
            let anonymous = acceptor
                .post(endpoint, None, "application/json", "{}".into())
                .await;
            assert_eq!(
                anonymous,
                fail(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID),
                "{endpoint}"
            );
        }
        let unknown = acceptor
            .post(
                "nothing",
                Some(INITIATOR_ID),
                "application/json",
                "{}".into(),
            )
            .await;
        assert_eq!(unknown.0, 404);
    }

    #[tokio::test]
    async fn cancel_answers_with_an_empty_success() {
        let acceptor = acceptor().await;
        let cancel = json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="});
        assert_eq!(
            acceptor.post_json("cancel", &cancel).await,
            (200, String::new())
        );
    }

    #[tokio::test]
    async fn taken_port_falls_back_to_a_random_one() {
        let taken = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
        let taken_port = taken.local_addr().unwrap().port();
        let (port_sender, published) = watch::channel(0);
        let server = PasteServer::new(i32::from(taken_port), Router::new(), port_sender);
        let port = server.start().await.unwrap();
        assert_ne!(port, taken_port);
        assert_eq!(*published.borrow(), port, "the bound port is published");
        server.stop().await;
    }

    #[tokio::test]
    async fn invalid_port_fails_startup() {
        let error = PasteServer::new(70_000, Router::new(), watch::channel(0).0)
            .start()
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn stopped_server_refuses_connections() {
        let acceptor = acceptor().await;
        acceptor.server.stop().await;
        let error = http()
            .post(acceptor.to.url("sync/pairing/v3/cancel"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_connect(), "{error}");
    }

    #[tokio::test]
    async fn pairing_v3_commit_registers_peer_immediately_from_sync_info_header() {
        use crate::app_info_factory::create_app_info;
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::{
            DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
        };
        use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
        use crate::net::sync_info_factory::SyncInfoFactory;
        use crate::platform_utils::platform;

        let acceptor = acceptor().await;
        let (_port_tx, port_rx) = watch::channel(16789u16);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: "[]".into(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".into(),
                    network_prefix_length: 24,
                    host_address: "192.168.10.55".into(),
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let advertiser = Arc::new(SyncInfoAdvertiser::new(
            interfaces,
            Arc::new(SyncInfoFactory::new(
                create_app_info(INITIATOR_ID.into()),
                EndpointInfoFactory::new(port_rx, platform().clone())
                    .with_device_id(format!("device-{INITIATOR_ID}")),
            )),
        ));
        let transport = Arc::new(
            PairingV3ClientApi::new(Arc::new(PasteClient::new(
                INITIATOR_ID.into(),
                Arc::new(SecureStore::in_memory()),
            )))
            .with_sync_info_advertiser(advertiser),
        );
        let (initiator, _, _) = service(INITIATOR_ID, Options::default(), transport);

        let PairingV3StartResult::Started { session_id, .. } = initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &acceptor.to)
            .await
        else {
            panic!("expected started");
        };
        let result = initiator
            .submit_pin(&session_id, &acceptor.displayed_pin(), &acceptor.to)
            .await;
        assert_eq!(
            result,
            PairingV3PinResult::Paired {
                peer_app_instance_id: ACCEPTOR_ID.into()
            }
        );

        // Commit ACK is written before `trust_peer_from_pairing` runs on response-body completion;
        // poll briefly so the server task finishes registering `SyncInfo` after the client reads
        // the ACK.
        let mut registered = None;
        for _ in 0..50 {
            if let Some(info) = acceptor
                .sync_runtime_info_dao
                .get_sync_runtime_info(INITIATOR_ID)
                .unwrap()
            {
                registered = Some(info);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let registered =
            registered.expect("acceptor must immediately register initiator SyncInfo on commit");
        assert_eq!(registered.port, 16789);
        assert_eq!(registered.host_info_list.len(), 1);
        assert_eq!(registered.host_info_list[0].host_address, "192.168.10.55");
        acceptor.server.stop().await;
    }

    #[tokio::test]
    async fn tracked_io_fires_flush_waiter_only_after_hyper_writes_and_flushes_ack() {
        use std::sync::atomic::AtomicBool;
        use tokio::io::AsyncWriteExt;

        struct GateWrite {
            written: Arc<Mutex<Vec<u8>>>,
            allow_write: Arc<AtomicBool>,
            waker: Arc<Mutex<Option<std::task::Waker>>>,
        }

        impl AsyncWrite for GateWrite {
            fn poll_write(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                if !self.allow_write.load(Ordering::SeqCst) {
                    *lock(&self.waker) = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                lock(&self.written).extend_from_slice(buf);
                Poll::Ready(Ok(buf.len()))
            }

            fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                if !self.allow_write.load(Ordering::SeqCst) {
                    *lock(&self.waker) = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let written = Arc::new(Mutex::new(Vec::new()));
        let allow_write = Arc::new(AtomicBool::new(false));
        let waker = Arc::new(Mutex::new(None));
        let handle = ResponseFlushHandle::new();
        let mut io = TrackedIo::new(
            GateWrite {
                written: written.clone(),
                allow_write: allow_write.clone(),
                waker: waker.clone(),
            },
            handle.clone(),
        );

        let rx = handle.wait_for_response_flush();
        let observed_bytes_on_fire = Arc::new(Mutex::new(None::<usize>));
        let observed_clone = observed_bytes_on_fire.clone();
        let written_clone = written.clone();
        let registration = tokio::spawn(async move {
            let _ = rx.await;
            let len = lock(&written_clone).len();
            *lock(&observed_clone) = Some(len);
        });

        let writer = tokio::spawn(async move {
            io.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            io.flush().await.unwrap();
            io
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            lock(&observed_bytes_on_fire).is_none(),
            "post-response registration must not fire before transport writes and flushes the ACK"
        );

        allow_write.store(true, Ordering::SeqCst);
        if let Some(w) = lock(&waker).take() {
            w.wake();
        }
        let _io = writer.await.unwrap();
        registration.await.unwrap();
        assert_eq!(
            *lock(&observed_bytes_on_fire),
            Some(40),
            "post-response registration must observe the full flushed HTTP ACK bytes"
        );
    }

    #[tokio::test]
    async fn tracked_io_preserves_vectored_writes_and_tracks_flush() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (server_res, client_res) = tokio::join!(listener.accept(), TcpStream::connect(addr));
        let (mut server_stream, _) = server_res.unwrap();
        let client_stream = client_res.unwrap();
        let inner_vectored = client_stream.is_write_vectored();

        let handle = ResponseFlushHandle::new();
        let mut tracked = TrackedIo::new(client_stream, handle.clone());
        assert_eq!(
            tracked.is_write_vectored(),
            inner_vectored,
            "TrackedIo must forward is_write_vectored from inner transport"
        );

        let rx = handle.wait_for_response_flush();
        let slices = [
            io::IoSlice::new(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n"),
            io::IoSlice::new(b"{}"),
        ];
        let mut written = 0usize;
        let expected = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        while written < expected.len() {
            let n = if written < slices[0].len() {
                let remaining = [io::IoSlice::new(&slices[0][written..]), slices[1]];
                tracked.write_vectored(&remaining).await.unwrap()
            } else {
                let remaining = [io::IoSlice::new(&slices[1][written - slices[0].len()..])];
                tracked.write_vectored(&remaining).await.unwrap()
            };
            assert!(n > 0);
            written += n;
        }
        tracked.flush().await.unwrap();
        rx.await
            .expect("vectored write + flush must notify flush waiter");

        let mut received = vec![0u8; expected.len()];
        server_stream.read_exact(&mut received).await.unwrap();
        assert_eq!(received, expected);
    }

    #[tokio::test]
    async fn tracked_io_drop_still_unblocks_flush_waiter_for_finally_registration() {
        let handle = ResponseFlushHandle::new();
        let rx = handle.wait_for_response_flush();
        {
            let _io = TrackedIo::new(tokio::io::sink(), handle);
        }
        assert!(
            rx.await.is_err(),
            "dropping the transport without flush must still unblock the waiter"
        );
    }
}
