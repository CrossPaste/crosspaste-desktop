//! Ports of Kotlin `DefaultServerModule.installModules` ([`server_module`]) and
//! `PasteServer` / `DesktopPasteServer` ([`PasteServer`]).
//!
//! Pairing v3, sync liveness, paste transfers, and authenticated WebSockets.

use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::tls_identity::extract_spki_sha256;
use hyper::body::{Bytes, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, Sleep};
use tokio_rustls::TlsAcceptor;
use tower_service::Service;

use crate::net::plugin::server_encryption::server_encryption;
use crate::net::routing::pairing_v3::pairing_v3_routing_with_sync;
use crate::net::routing::paste::{PasteRouting, paste_routing};
use crate::net::routing::pull::{PullRouting, pull_routing};
use crate::net::routing::sync::{SyncRouting, sync_routing};
use crate::net::routing::tls_bootstrap::tls_bootstrap_routing;
use crate::net::tls::{
    AuthenticatedPeer, TransportContext, build_server_config, transport_policy_middleware,
};
use crate::net::ws::{WsClientConnector, ws_routing};
use crate::pairing::lock;
use crate::pairing::protocol_service::PairingProtocolV3Service;
use crate::pairing::version_coordinator::PairingVersionCoordinator;
use crate::secure::SecureStore;

/// How long `stop` waits for in-flight requests before dropping them (Ktor's default stop
/// grace period plus timeout).
const STOP_TIMEOUT: Duration = Duration::from_secs(1);
/// Maximum time a newly accepted TCP connection may stay idle before sending its protocol header
/// (guards against Slowloris-style connections stalling the TLS/HTTP peek).
const DEFAULT_PEEK_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum time allowed to finish reading HTTP/1.1 request headers after protocol detection.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum idle interval allowed between HTTP request body frames before timing out the read.
/// Resets on every received frame so continuous large file uploads complete normally while
/// stalled request bodies cannot pin connection permits indefinitely.
const DEFAULT_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum time allowed to complete the TLS 1.3 handshake after peeking a ClientHello.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound on concurrent inbound connections handled by [`PasteServer`].
const MAX_CONCURRENT_CONNECTIONS: usize = 256;
/// TLS record content type for Handshake (`0x16`).
const TLS_CONTENT_TYPE_HANDSHAKE: u8 = 0x16;
/// TLS record legacy major version (`0x03`, used by TLS 1.0–1.3 ClientHello records).
const TLS_LEGACY_MAJOR_VERSION: u8 = 0x03;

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
    /// Connection slot permit held for the full lifetime of the underlying TCP socket (including
    /// after HTTP -> WebSocket upgrade, when Hyper hands `TrackedIo` to the upgraded WS task).
    _permit: Option<OwnedSemaphorePermit>,
}

impl<S> TrackedIo<S> {
    #[cfg(test)]
    fn new(inner: S, flush_handle: ResponseFlushHandle) -> Self {
        Self {
            inner,
            flush_handle,
            _permit: None,
        }
    }

    fn with_permit(
        inner: S,
        flush_handle: ResponseFlushHandle,
        permit: OwnedSemaphorePermit,
    ) -> Self {
        Self {
            inner,
            flush_handle,
            _permit: Some(permit),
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

#[derive(Clone)]
struct ServerTlsState {
    acceptor: TlsAcceptor,
    secure_store: Arc<SecureStore>,
}

/// Every route the paste server serves, behind transport-layer mTLS/ratchet policy enforcement and
/// plaintext body encryption (Kotlin's `ServerEncryptPlugin` and `ServerDecryptPlugin`).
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
    let ws_sessions = ws_connector.sessions().clone();
    Router::new()
        .merge(sync_routing(sync.clone()))
        .merge(tls_bootstrap_routing(
            sync.app_info.app_instance_id.clone(),
            secure_store.clone(),
            ws_sessions,
        ))
        .merge(pairing_v3_routing_with_sync(
            pairing_protocol_v3_service,
            version_coordinator,
            Some(sync),
        ))
        .merge(pull_routing(pull))
        .merge(paste_routing(paste))
        .merge(ws_routing(ws_connector))
        .layer(middleware::from_fn_with_state(
            secure_store.clone(),
            server_encryption,
        ))
        .layer(middleware::from_fn_with_state(
            secure_store,
            transport_policy_middleware,
        ))
        .layer(middleware::from_fn(log_request))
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

/// Wraps an incoming HTTP request body so that reading stalls longer than `idle_timeout` fail
/// with `TimedOut`, while active streams reset the deadline on every frame.
struct IdleTimeoutBody<B> {
    inner: B,
    idle_timeout: Duration,
    sleep: Option<Pin<Box<Sleep>>>,
    timed_out: Arc<AtomicBool>,
}

impl<B> IdleTimeoutBody<B> {
    fn new(inner: B, idle_timeout: Duration, timed_out: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            idle_timeout,
            sleep: None,
            timed_out,
        }
    }
}

impl<B> HttpBody for IdleTimeoutBody<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
    B::Error: Into<axum::BoxError>,
{
    type Data = Bytes;
    type Error = axum::BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                self.sleep = None;
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(err))) => {
                self.sleep = None;
                Poll::Ready(Some(Err(err.into())))
            }
            Poll::Ready(None) => {
                self.sleep = None;
                Poll::Ready(None)
            }
            Poll::Pending => {
                let timeout = self.idle_timeout;
                let sleep = self.sleep.get_or_insert_with(|| {
                    Box::pin(tokio::time::sleep_until(Instant::now() + timeout))
                });
                if sleep.as_mut().poll(cx).is_ready() {
                    self.timed_out.store(true, Ordering::Release);
                    Poll::Ready(Some(Err(Box::new(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "request body read timed out",
                    )))))
                } else {
                    Poll::Pending
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

#[derive(Clone, Copy)]
struct ConnectionLimits {
    max_connections: usize,
    peek_timeout: Duration,
    body_idle_timeout: Duration,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            max_connections: MAX_CONCURRENT_CONNECTIONS,
            peek_timeout: DEFAULT_PEEK_TIMEOUT,
            body_idle_timeout: DEFAULT_BODY_IDLE_TIMEOUT,
        }
    }
}

struct Running {
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

pub struct PasteServer {
    configured_port: i32,
    router: Router,
    tls: Option<ServerTlsState>,
    limits: ConnectionLimits,
    /// Kotlin `portFlow`: the bound port, published once the server listens.
    port: watch::Sender<u16>,
    running: Mutex<Option<Running>>,
}

impl PasteServer {
    pub fn new(configured_port: i32, router: Router, port: watch::Sender<u16>) -> Self {
        Self {
            configured_port,
            router,
            tls: None,
            limits: ConnectionLimits::default(),
            port,
            running: Mutex::default(),
        }
    }

    /// Enables single-port TLS 1.3 + plaintext HTTP multiplexing using this device's
    /// [`crosspaste_crypto::TlsIdentity`] and [`SecureStore`] pin table.
    pub fn with_tls(mut self, secure_store: Arc<SecureStore>) -> Result<Self, rustls::Error> {
        let server_config = build_server_config(secure_store.tls_identity())?;
        self.tls = Some(ServerTlsState {
            acceptor: TlsAcceptor::from(server_config),
            secure_store,
        });
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) fn with_peek_timeout(mut self, timeout: Duration) -> Self {
        self.limits.peek_timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_body_idle_timeout(mut self, timeout: Duration) -> Self {
        self.limits.body_idle_timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_max_connections(mut self, max_connections: usize) -> Self {
        self.limits.max_connections = max_connections;
        self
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
        let (shutdown, shutdown_rx) = watch::channel(false);
        let router = self.router.clone();
        let tls = self.tls.clone();
        let limits = self.limits;
        let task = tokio::spawn(async move {
            run_accept_loop(listener, router, tls, limits, shutdown_rx).await;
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
        let _ = running.shutdown.send(true);
        if tokio::time::timeout(STOP_TIMEOUT, &mut running.task)
            .await
            .is_err()
        {
            running.task.abort();
        }
        tracing::info!("Server stopped");
    }
}

async fn run_accept_loop(
    listener: TcpListener,
    router: Router,
    tls: Option<ServerTlsState>,
    limits: ConnectionLimits,
    mut shutdown: watch::Receiver<bool>,
) {
    let connection_slots = Arc::new(Semaphore::new(limits.max_connections));
    let mut connections = JoinSet::new();

    loop {
        while connections.try_join_next().is_some() {}

        let accepted = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => break,
            result = listener.accept() => result,
        };
        let (stream, remote) = match accepted {
            Ok(pair) => pair,
            Err(e) => {
                tracing::debug!("paste server accept error: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };

        let Ok(permit) = connection_slots.clone().try_acquire_owned() else {
            tracing::warn!(%remote, "paste server connection limit reached; dropping connection");
            drop(stream);
            continue;
        };

        let _ = stream.set_nodelay(true);
        let router = router.clone();
        let tls = tls.clone();
        let conn_shutdown = shutdown.clone();
        connections.spawn(async move {
            handle_connection(stream, remote, router, tls, limits, permit, conn_shutdown).await;
        });
    }

    // Drain in-flight connections gracefully; `PasteServer::stop` enforces `STOP_TIMEOUT` and
    // aborts this task (dropping `connections` and aborting stragglers) if the deadline expires.
    while connections.join_next().await.is_some() {}
}

enum PeekOutcome {
    Tls,
    Plaintext,
    Closed,
}

async fn peek_protocol(stream: &TcpStream, timeout: Duration) -> Result<PeekOutcome, ()> {
    tokio::time::timeout(timeout, async {
        let mut buf = [0u8; 3];
        loop {
            match stream.peek(&mut buf).await {
                Ok(0) => return PeekOutcome::Closed,
                Ok(n) => {
                    if buf[0] != TLS_CONTENT_TYPE_HANDSHAKE {
                        return PeekOutcome::Plaintext;
                    }
                    if n >= 2 && buf[1] != TLS_LEGACY_MAJOR_VERSION {
                        return PeekOutcome::Plaintext;
                    }
                    if n >= 3 {
                        return PeekOutcome::Tls;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(e) => {
                    tracing::debug!("paste server peek error: {e}");
                    return PeekOutcome::Closed;
                }
            }
        }
    })
    .await
    .map_err(|_| ())
}

async fn handle_connection(
    stream: TcpStream,
    remote: SocketAddr,
    router: Router,
    tls: Option<ServerTlsState>,
    limits: ConnectionLimits,
    permit: OwnedSemaphorePermit,
    mut shutdown: watch::Receiver<bool>,
) {
    let local = stream.local_addr().ok();
    let flush_handle = ResponseFlushHandle::new();

    if let Some(tls_state) = tls {
        let outcome = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => return,
            outcome = peek_protocol(&stream, limits.peek_timeout) => outcome,
        };
        match outcome {
            Ok(PeekOutcome::Tls) => {
                // Wrap the raw TCP stream in `TrackedIo` underneath TLS so both
                // `ResponseFlushHandle` and the connection slot permit stay bound to the real
                // socket until close (including across HTTP -> WSS upgrades).
                let tracked = TrackedIo::with_permit(stream, flush_handle.clone(), permit);
                let handshake = tokio::select! {
                    _ = wait_for_shutdown(&mut shutdown) => return,
                    res = tokio::time::timeout(
                        TLS_HANDSHAKE_TIMEOUT,
                        tls_state.acceptor.accept(tracked),
                    ) => res,
                };
                let tls_stream = match handshake {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(e)) => {
                        tracing::debug!(%remote, "TLS handshake failed: {e}");
                        return;
                    }
                    Err(_) => {
                        tracing::debug!(%remote, "TLS handshake timed out");
                        return;
                    }
                };
                let peer_spki_sha256 = tls_stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .and_then(|cert| extract_spki_sha256(cert.as_ref()).ok());
                serve_http1_connection(
                    tls_stream,
                    router,
                    remote,
                    local,
                    flush_handle,
                    limits.body_idle_timeout,
                    Some((peer_spki_sha256, tls_state.secure_store)),
                    shutdown,
                )
                .await;
                return;
            }
            Ok(PeekOutcome::Plaintext) => {}
            Ok(PeekOutcome::Closed) => return,
            Err(()) => {
                tracing::debug!(%remote, "paste server peek timed out; closing idle connection");
                return;
            }
        }
    }

    let tracked = TrackedIo::with_permit(stream, flush_handle.clone(), permit);
    serve_http1_connection(
        tracked,
        router,
        remote,
        local,
        flush_handle,
        limits.body_idle_timeout,
        None,
        shutdown,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn serve_http1_connection<I>(
    io: I,
    router: Router,
    remote: SocketAddr,
    local: Option<SocketAddr>,
    flush_handle: ResponseFlushHandle,
    body_idle_timeout: Duration,
    tls_peer: Option<(Option<SpkiSha256>, Arc<SecureStore>)>,
    mut shutdown: watch::Receiver<bool>,
) where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if *shutdown.borrow() {
        return;
    }

    let service = service_fn(move |req: http::Request<Incoming>| {
        let mut router = router.clone();
        let flush_handle = flush_handle.clone();
        let tls_peer = tls_peer.clone();
        async move {
            let body_timed_out = Arc::new(AtomicBool::new(false));
            let mut request = req.map(|incoming| {
                Body::new(IdleTimeoutBody::new(
                    incoming,
                    body_idle_timeout,
                    body_timed_out.clone(),
                ))
            });
            request.extensions_mut().insert(ConnectInfo(remote));
            if let Some(local) = local {
                request.extensions_mut().insert(LocalAddr(local));
            }
            request.extensions_mut().insert(flush_handle);
            match tls_peer {
                Some((peer_spki_sha256, secure_store)) => {
                    let authenticated_peer = peer_spki_sha256.and_then(|spki| {
                        match secure_store.find_peer_by_spki_sha256(&spki) {
                            Ok(peer) => peer,
                            Err(e) => {
                                tracing::error!("Failed to look up TLS peer pin: {e}");
                                None
                            }
                        }
                    });
                    if let Some(ref peer_id) = authenticated_peer {
                        request
                            .extensions_mut()
                            .insert(AuthenticatedPeer(peer_id.clone()));
                    }
                    request.extensions_mut().insert(TransportContext::Tls {
                        peer_spki_sha256,
                        authenticated_peer,
                    });
                }
                None => {
                    request.extensions_mut().insert(TransportContext::Plaintext);
                }
            }
            let mut response = router.call(request).await?;
            if body_timed_out.load(Ordering::Acquire) {
                tracing::debug!(%remote, "closing connection after request body idle timeout");
                response
                    .headers_mut()
                    .insert(header::CONNECTION, HeaderValue::from_static("close"));
            }
            Ok::<_, std::convert::Infallible>(response)
        }
    });

    let mut conn = Box::pin(
        http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_READ_TIMEOUT)
            .serve_connection(TokioIo::new(io), service)
            .with_upgrades(),
    );

    tokio::select! {
        res = conn.as_mut() => {
            if let Err(e) = res {
                tracing::debug!(%remote, "paste server connection error: {e}");
            }
        }
        _ = wait_for_shutdown(&mut shutdown) => {
            conn.as_mut().graceful_shutdown();
            let _ = conn.await;
        }
    }
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|&stopped| stopped).await;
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
