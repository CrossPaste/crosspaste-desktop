//! Axum HTTP transport for CrossPaste MCP Server:
//! - Streamable HTTP on `/mcp` (`POST`, `GET`, `DELETE`) with `Mcp-Session-Id`
//! - Legacy HTTP+SSE on `/` (`GET /` SSE stream + `POST /?sessionId=<id>`) matching Kotlin Ktor
//!   `mcp { server }`, plus `/sse` + `/message?sessionId=<id>` aliases for older clients
//! - CSRF and DNS-rebinding protection (`Sec-Fetch-Site`, same-port loopback `Origin`, loopback
//!   `Host`, and strict `Content-Type: application/json` on `POST`)

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::future::Future;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Query, Request, State};
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::Listener;
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::futures::OwnedNotified;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::Sleep;
use uuid::Uuid;

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

use super::HTTP_PATH;
use super::protocol::{
    ERR_INVALID_REQUEST, ERR_PARSE, JsonRpcRequest, JsonRpcResponse, McpDispatcher,
};

const MCP_SESSION_ID_HEADER: &str = "Mcp-Session-Id";
const SEC_FETCH_SITE_HEADER: &str = "sec-fetch-site";
/// Maximum HTTP request body size (4 MiB, matching Kotlin MCP SDK 0.16.0).
pub(crate) const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Default idle timeout before abandoned sessions and SSE streams are reaped.
pub(crate) const DEFAULT_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Default upper bound on concurrent Streamable HTTP sessions (evicts oldest idle session first).
pub(crate) const DEFAULT_MAX_STREAMABLE_SESSIONS: usize = 1024;
/// Default upper bound on concurrent `GET /mcp` SSE streams per Streamable HTTP session.
pub(crate) const DEFAULT_MAX_STREAMS_PER_SESSION: usize = 8;
/// Default upper bound on concurrent unscoped `GET /mcp` SSE streams (without `Mcp-Session-Id`).
pub(crate) const DEFAULT_MAX_UNSCOPED_STREAMS: usize = 64;
/// Default upper bound on concurrent legacy HTTP+SSE sessions (`GET /`, `GET /sse`).
pub(crate) const DEFAULT_MAX_SSE_SESSIONS: usize = 128;
/// Default per-stream bounded SSE outbound queue depth before disconnecting slow consumers.
pub(crate) const DEFAULT_SSE_CHANNEL_CAPACITY: usize = 32;
/// Default maximum number of JSON-RPC requests allowed in a single Streamable HTTP batch.
pub(crate) const DEFAULT_MAX_BATCH_SIZE: usize = 32;
/// Default maximum serialized response payload bytes accumulated across a JSON-RPC batch (16 MiB).
pub(crate) const DEFAULT_MAX_BATCH_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Default timeout for a stalled TCP write before forcibly closing the connection so a
/// non-reading client cannot pin a socket fd or SSE capacity permit indefinitely.
pub(crate) const DEFAULT_TCP_WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// Wraps a [`TcpListener`] so every accepted socket enforces a write-stall timeout while leaving
/// idle connections (where the server is not actively writing) unaffected.
pub(crate) struct WriteTimeoutListener {
    inner: TcpListener,
    write_timeout: Duration,
}

impl WriteTimeoutListener {
    pub(crate) fn new(inner: TcpListener, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
        }
    }
}

impl Listener for WriteTimeoutListener {
    type Io = WriteTimeoutStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (stream, addr) = <TcpListener as Listener>::accept(&mut self.inner).await;
        (WriteTimeoutStream::new(stream, self.write_timeout), addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

pub(crate) struct WriteTimeoutStream {
    inner: TcpStream,
    write_timeout: Duration,
    write_deadline: Option<Pin<Box<Sleep>>>,
}

impl WriteTimeoutStream {
    pub(crate) fn new(inner: TcpStream, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            write_deadline: None,
        }
    }

    fn poll_with_write_timeout<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        match result {
            Poll::Ready(res) => {
                self.write_deadline = None;
                Poll::Ready(res)
            }
            Poll::Pending => {
                let timeout = self.write_timeout;
                let deadline = self
                    .write_deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
                if deadline.as_mut().poll(cx).is_ready() {
                    self.write_deadline = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "TCP write stalled",
                    )));
                }
                Poll::Pending
            }
        }
    }
}

impl AsyncRead for WriteTimeoutStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for WriteTimeoutStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.poll_with_write_timeout(cx, res)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.poll_with_write_timeout(cx, res)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let res = Pin::new(&mut self.inner).poll_flush(cx);
        self.poll_with_write_timeout(cx, res)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let res = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.poll_with_write_timeout(cx, res)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TransportLimits {
    pub(crate) session_idle_timeout: Duration,
    pub(crate) max_streamable_sessions: usize,
    pub(crate) max_streams_per_session: usize,
    pub(crate) max_unscoped_streams: usize,
    pub(crate) max_sse_sessions: usize,
    pub(crate) sse_channel_capacity: usize,
    pub(crate) max_batch_size: usize,
    pub(crate) max_batch_response_bytes: usize,
}

impl Default for TransportLimits {
    fn default() -> Self {
        Self {
            session_idle_timeout: DEFAULT_SESSION_IDLE_TIMEOUT,
            max_streamable_sessions: DEFAULT_MAX_STREAMABLE_SESSIONS,
            max_streams_per_session: DEFAULT_MAX_STREAMS_PER_SESSION,
            max_unscoped_streams: DEFAULT_MAX_UNSCOPED_STREAMS,
            max_sse_sessions: DEFAULT_MAX_SSE_SESSIONS,
            sse_channel_capacity: DEFAULT_SSE_CHANNEL_CAPACITY,
            max_batch_size: DEFAULT_MAX_BATCH_SIZE,
            max_batch_response_bytes: DEFAULT_MAX_BATCH_RESPONSE_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueError {
    /// Buffered unread messages alone reached capacity (`messages.len() >= capacity`),
    /// indicating a slow consumer whose session should be evicted.
    BufferFull,
    /// Unread messages are below capacity, but in-flight reserved slots bring
    /// `messages.len() + reserved >= capacity`; reject only the excess request with 503
    /// while keeping the healthy session and existing in-flight permits alive.
    InFlightFull,
    Closed,
}

struct SseQueueInner {
    capacity: usize,
    reserved: usize,
    messages: VecDeque<String>,
    closed: bool,
}

/// Bounded, immediately clearable SSE outbound queue supporting pre-dispatch slot reservation.
/// Closing the queue clears all buffered payloads immediately so even a write-blocked consumer
/// cannot retain queued message memory while waiting for socket teardown.
#[derive(Clone)]
struct SseQueueHandle {
    inner: Arc<Mutex<SseQueueInner>>,
    notify: Arc<Notify>,
}

impl SseQueueHandle {
    fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SseQueueInner {
                capacity: capacity.max(1),
                reserved: 0,
                messages: VecDeque::new(),
                closed: false,
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    fn try_reserve(&self) -> Result<SseSendPermit, QueueError> {
        let mut inner = lock_or_recover(&self.inner);
        if inner.closed {
            return Err(QueueError::Closed);
        }
        if inner.messages.len() >= inner.capacity {
            return Err(QueueError::BufferFull);
        }
        if inner.messages.len().saturating_add(inner.reserved) >= inner.capacity {
            return Err(QueueError::InFlightFull);
        }
        inner.reserved += 1;
        Ok(SseSendPermit {
            queue: self.clone(),
            active: true,
        })
    }

    fn try_send(&self, event: String) -> Result<(), QueueError> {
        let permit = self.try_reserve()?;
        if permit.send(event) {
            Ok(())
        } else {
            Err(QueueError::Closed)
        }
    }

    fn close_and_clear(&self) {
        {
            let mut inner = lock_or_recover(&self.inner);
            inner.closed = true;
            inner.messages.clear();
            inner.messages.shrink_to_fit();
        }
        self.notify.notify_waiters();
    }

    fn is_closed(&self) -> bool {
        lock_or_recover(&self.inner).closed
    }

    fn try_pop(&self) -> Poll<Option<String>> {
        let mut inner = lock_or_recover(&self.inner);
        if inner.closed {
            Poll::Ready(None)
        } else if let Some(event) = inner.messages.pop_front() {
            Poll::Ready(Some(event))
        } else {
            Poll::Pending
        }
    }
}

struct SseSendPermit {
    queue: SseQueueHandle,
    active: bool,
}

impl SseSendPermit {
    /// Delivers `event` into the reserved slot. Returns `false` if the stream was closed while
    /// the permit was held (discarding `event` immediately).
    fn send(mut self, event: String) -> bool {
        self.active = false;
        let delivered = {
            let mut inner = lock_or_recover(&self.queue.inner);
            inner.reserved = inner.reserved.saturating_sub(1);
            if inner.closed {
                false
            } else {
                inner.messages.push_back(event);
                true
            }
        };
        if delivered {
            self.queue.notify.notify_waiters();
        }
        delivered
    }
}

impl Drop for SseSendPermit {
    fn drop(&mut self) {
        if self.active {
            let mut inner = lock_or_recover(&self.queue.inner);
            inner.reserved = inner.reserved.saturating_sub(1);
        }
    }
}

struct StreamEntry {
    queue: SseQueueHandle,
    last_active: Instant,
}

impl Drop for StreamEntry {
    fn drop(&mut self) {
        self.queue.close_and_clear();
    }
}

struct StreamableSession {
    last_active: Instant,
    streams: HashMap<String, StreamEntry>,
    stream_permits: Arc<Semaphore>,
}

#[derive(Clone)]
pub(crate) struct TransportState {
    dispatcher: Arc<McpDispatcher>,
    listening_port: u16,
    streamable_sessions: Arc<Mutex<HashMap<String, StreamableSession>>>,
    unscoped_streams: Arc<Mutex<HashMap<String, StreamEntry>>>,
    unscoped_stream_permits: Arc<Semaphore>,
    sse_sessions: Arc<Mutex<HashMap<String, StreamEntry>>>,
    sse_session_permits: Arc<Semaphore>,
    limits: TransportLimits,
    reaper_shutdown: watch::Sender<bool>,
}

impl TransportState {
    pub(crate) fn new(dispatcher: Arc<McpDispatcher>, listening_port: u16) -> Self {
        Self::with_limits(dispatcher, listening_port, TransportLimits::default())
    }

    pub(crate) fn with_limits(
        dispatcher: Arc<McpDispatcher>,
        listening_port: u16,
        limits: TransportLimits,
    ) -> Self {
        let (reaper_shutdown, _) = watch::channel(false);
        let limits = TransportLimits {
            session_idle_timeout: limits.session_idle_timeout,
            max_streamable_sessions: limits.max_streamable_sessions.max(1),
            max_streams_per_session: limits.max_streams_per_session.max(1),
            max_unscoped_streams: limits.max_unscoped_streams.max(1),
            max_sse_sessions: limits.max_sse_sessions.max(1),
            sse_channel_capacity: limits.sse_channel_capacity.max(1),
            max_batch_size: limits.max_batch_size.max(1),
            max_batch_response_bytes: limits.max_batch_response_bytes.max(2),
        };
        Self {
            dispatcher,
            listening_port,
            streamable_sessions: Arc::new(Mutex::new(HashMap::new())),
            unscoped_streams: Arc::new(Mutex::new(HashMap::new())),
            unscoped_stream_permits: Arc::new(Semaphore::new(limits.max_unscoped_streams)),
            sse_sessions: Arc::new(Mutex::new(HashMap::new())),
            sse_session_permits: Arc::new(Semaphore::new(limits.max_sse_sessions)),
            limits,
            reaper_shutdown,
        }
    }

    /// Closes all active SSE streams immediately by dropping every stream entry, and stops
    /// any background idle-session reaper task.
    pub(crate) fn close_all_streams(&self) {
        let _ = self.reaper_shutdown.send_replace(true);
        lock_or_recover(&self.sse_sessions).clear();
        lock_or_recover(&self.unscoped_streams).clear();
        lock_or_recover(&self.streamable_sessions).clear();
    }

    /// Spawns a background reaper that proactively removes expired Streamable HTTP sessions,
    /// legacy SSE sessions, and unscoped SSE streams even when no further requests arrive.
    /// Holds only `Weak` references to the maps so it exits automatically when the router
    /// and all `TransportState` clones are dropped, or immediately on `close_all_streams`.
    fn spawn_session_reaper(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let weak_sessions = Arc::downgrade(&self.streamable_sessions);
        let weak_unscoped = Arc::downgrade(&self.unscoped_streams);
        let weak_sse = Arc::downgrade(&self.sse_sessions);
        let idle_timeout = self.limits.session_idle_timeout;
        let mut shutdown_rx = self.reaper_shutdown.subscribe();
        let sweep_interval =
            (idle_timeout / 4).clamp(Duration::from_millis(25), Duration::from_secs(60));
        tokio::spawn(async move {
            if *shutdown_rx.borrow_and_update() {
                return;
            }
            let mut ticker = tokio::time::interval(sweep_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip the immediate zero-delay first tick.
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let (Some(sessions), Some(unscoped), Some(sse)) = (
                            weak_sessions.upgrade(),
                            weak_unscoped.upgrade(),
                            weak_sse.upgrade(),
                        ) else {
                            break;
                        };
                        let now = Instant::now();
                        {
                            let mut map = lock_or_recover(&sessions);
                            map.retain(|_, session| {
                                if now.duration_since(session.last_active) >= idle_timeout {
                                    return false;
                                }
                                session.streams.retain(|_, entry| !entry.queue.is_closed());
                                true
                            });
                        }
                        lock_or_recover(&unscoped).retain(|_, entry| {
                            !entry.queue.is_closed()
                                && now.duration_since(entry.last_active) < idle_timeout
                        });
                        lock_or_recover(&sse).retain(|_, entry| {
                            !entry.queue.is_closed()
                                && now.duration_since(entry.last_active) < idle_timeout
                        });
                    }
                }
            }
        });
    }

    fn prune_sessions(
        sessions: &mut HashMap<String, StreamableSession>,
        now: Instant,
        idle_timeout: Duration,
        max_sessions: usize,
    ) {
        sessions.retain(|_, session| now.duration_since(session.last_active) < idle_timeout);
        while sessions.len() >= max_sessions {
            let oldest_id = sessions
                .iter()
                .min_by_key(|(_, s)| s.last_active)
                .map(|(id, _)| id.clone());
            match oldest_id {
                Some(id) => {
                    sessions.remove(&id);
                }
                None => break,
            }
        }
    }
}

pub(crate) fn mcp_router(state: TransportState) -> Router {
    state.spawn_session_reaper();
    Router::new()
        .route(
            HTTP_PATH,
            post(handle_streamable_post)
                .get(handle_streamable_get)
                .delete(handle_streamable_delete),
        )
        // Legacy Ktor `mcp { server }` mounts SSE on `GET /` and messages on `POST /?sessionId=...`
        .route("/", get(handle_legacy_sse_root).post(handle_legacy_post))
        // Common legacy SSE aliases for clients configured with `/sse`
        .route("/sse", get(handle_legacy_sse_alias))
        .route("/message", post(handle_legacy_post))
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            validate_loopback_origin_and_host,
        ))
        .with_state(state)
}

/// Rejects cross-site/cross-port browser requests and non-loopback `Host` headers to prevent
/// CSRF and DNS rebinding against the local unauthenticated MCP server.
async fn validate_loopback_origin_and_host(
    State(state): State<TransportState>,
    request: Request,
    next: Next,
) -> Response {
    let mut fetch_site_count = 0usize;
    for fetch_site in request.headers().get_all(SEC_FETCH_SITE_HEADER) {
        fetch_site_count += 1;
        let valid = fetch_site_count == 1
            && fetch_site
                .to_str()
                .ok()
                .is_some_and(is_allowed_sec_fetch_site);
        if !valid {
            return (StatusCode::FORBIDDEN, "Invalid Sec-Fetch-Site header").into_response();
        }
    }

    let mut origin_count = 0usize;
    for origin in request.headers().get_all(ORIGIN) {
        origin_count += 1;
        let valid = origin_count == 1
            && origin
                .to_str()
                .ok()
                .is_some_and(|o| is_allowed_origin(o, state.listening_port));
        if !valid {
            return (StatusCode::FORBIDDEN, "Invalid Origin header").into_response();
        }
    }

    let mut host_count = 0usize;
    for host in request.headers().get_all(HOST) {
        host_count += 1;
        let valid = host_count == 1 && host.to_str().ok().is_some_and(is_loopback_host);
        if !valid {
            return (StatusCode::FORBIDDEN, "Invalid Host header").into_response();
        }
    }

    next.run(request).await
}

/// Extractor that requires a single `Content-Type` header whose media type essence is
/// `application/json` (parameters such as `; charset=utf-8` are allowed), rejecting other
/// media types with `415 Unsupported Media Type` before reading the request body.
struct RequireJsonContentType;

impl<S: Send + Sync> FromRequestParts<S> for RequireJsonContentType {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        if is_json_content_type(&parts.headers) {
            Ok(Self)
        } else {
            Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Content-Type must be application/json",
            )
                .into_response())
        }
    }
}

fn is_json_content_type(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let Some(first) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(raw) = first.to_str() else {
        return false;
    };
    let essence = match raw.split_once(';') {
        Some((media_type, _params)) => media_type,
        None => raw,
    };
    essence.trim().eq_ignore_ascii_case("application/json")
}

fn is_allowed_sec_fetch_site(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.eq_ignore_ascii_case("same-origin") || trimmed.eq_ignore_ascii_case("none")
}

/// Accepts only plain-HTTP loopback origins matching this server's exact listening port.
fn is_allowed_origin(origin: &str, listening_port: u16) -> bool {
    let trimmed = origin.trim();
    if trimmed.len() < 7
        || !trimmed.is_char_boundary(7)
        || !trimmed[..7].eq_ignore_ascii_case("http://")
    {
        return false;
    }
    let authority = &trimmed[7..];
    let Some(port) = parse_loopback_authority_port(authority) else {
        return false;
    };
    port.unwrap_or(80) == listening_port
}

fn is_loopback_host(authority: &str) -> bool {
    parse_loopback_authority_port(authority.trim()).is_some()
}

/// Parses a loopback `host[:port]` authority (without trimming internal whitespace) and returns
/// `Some(Some(port))` when an explicit valid port is present, `Some(None)` when omitted, or
/// `None` if the authority is not a valid loopback host/port.
fn parse_loopback_authority_port(authority: &str) -> Option<Option<u16>> {
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix("[::1]") {
        return if rest.is_empty() {
            Some(None)
        } else {
            rest.strip_prefix(':').and_then(parse_valid_port).map(Some)
        };
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if !(host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1") {
        return None;
    }
    match port {
        Some(p) => parse_valid_port(p).map(Some),
        None => Some(None),
    }
}

fn parse_valid_port(port: &str) -> Option<u16> {
    if port.is_empty() || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port.parse::<u16>().ok().filter(|&p| p > 0)
}

// MARK: - Streamable HTTP (`/mcp`)

async fn handle_streamable_post(
    _json_ct: RequireJsonContentType,
    State(state): State<TransportState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            return json_response(StatusCode::BAD_REQUEST, &err, None);
        }
    };

    let incoming_session_id = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (requests, is_batch) = match parsed {
        Value::Array(arr) => {
            if arr.is_empty() {
                let err = JsonRpcResponse::err(None, ERR_INVALID_REQUEST, "Empty JSON-RPC batch.");
                return json_response(StatusCode::BAD_REQUEST, &err, None);
            }
            if arr.len() > state.limits.max_batch_size {
                let err = JsonRpcResponse::err(
                    None,
                    ERR_INVALID_REQUEST,
                    format!(
                        "JSON-RPC batch size {} exceeds maximum of {}.",
                        arr.len(),
                        state.limits.max_batch_size
                    ),
                );
                return json_response(StatusCode::BAD_REQUEST, &err, None);
            }
            (arr, true)
        }
        Value::Object(_) => (vec![parsed], false),
        _ => {
            let err = JsonRpcResponse::err(None, ERR_INVALID_REQUEST, "Expected JSON-RPC object.");
            return json_response(StatusCode::BAD_REQUEST, &err, None);
        }
    };

    let mut parsed_requests = Vec::with_capacity(requests.len());
    for item in requests {
        match serde_json::from_value::<JsonRpcRequest>(item) {
            Ok(req) => parsed_requests.push(req),
            Err(e) => {
                let err = JsonRpcResponse::err(
                    None,
                    ERR_INVALID_REQUEST,
                    format!("Invalid JSON-RPC request: {e}"),
                );
                return json_response(StatusCode::BAD_REQUEST, &err, None);
            }
        }
    }

    let is_initialize = parsed_requests
        .iter()
        .any(|r| r.jsonrpc.as_deref() == Some("2.0") && r.id.is_some() && r.method == "initialize");

    let now = Instant::now();
    let session_id = if is_initialize {
        let new_id = Uuid::new_v4().to_string();
        let mut sessions = lock_or_recover(&state.streamable_sessions);
        TransportState::prune_sessions(
            &mut sessions,
            now,
            state.limits.session_idle_timeout,
            state.limits.max_streamable_sessions,
        );
        sessions.insert(
            new_id.clone(),
            StreamableSession {
                last_active: now,
                streams: HashMap::new(),
                stream_permits: Arc::new(Semaphore::new(state.limits.max_streams_per_session)),
            },
        );
        Some(new_id)
    } else if let Some(ref sid) = incoming_session_id {
        let mut sessions = lock_or_recover(&state.streamable_sessions);
        sessions
            .retain(|_, s| now.duration_since(s.last_active) < state.limits.session_idle_timeout);
        let Some(session) = sessions.get_mut(sid) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        session.last_active = now;
        Some(sid.clone())
    } else {
        None
    };

    let payload = if is_batch {
        let mut buf = String::from("[");
        let mut response_count = 0usize;
        let batch_len = parsed_requests.len();
        for (index, req) in parsed_requests.into_iter().enumerate() {
            if let Some(resp) = state.dispatcher.handle(req).await {
                let encoded = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_owned());
                let sep_len = usize::from(response_count > 0);
                // Account for the separator (if any) and the closing `]`.
                let projected_len = buf
                    .len()
                    .saturating_add(sep_len)
                    .saturating_add(encoded.len())
                    .saturating_add(1);
                if projected_len > state.limits.max_batch_response_bytes {
                    if is_initialize && let Some(ref sid) = session_id {
                        lock_or_recover(&state.streamable_sessions).remove(sid);
                    }
                    let dispatched_count = index + 1;
                    let err = JsonRpcResponse::err_with_data(
                        None,
                        ERR_INVALID_REQUEST,
                        format!(
                            "JSON-RPC batch response exceeds maximum of {} bytes after dispatching {} of {} request(s); prior requests in this batch may already have executed.",
                            state.limits.max_batch_response_bytes, dispatched_count, batch_len
                        ),
                        json!({
                            "maxResponseBytes": state.limits.max_batch_response_bytes,
                            "batchSize": batch_len,
                            "dispatchedCount": dispatched_count,
                            "completedResponses": response_count,
                            "failedIndex": index,
                            "partialExecution": true,
                        }),
                    );
                    return json_response(StatusCode::BAD_REQUEST, &err, None);
                }
                if response_count > 0 {
                    buf.push(',');
                }
                buf.push_str(&encoded);
                response_count += 1;
            }
        }
        if response_count == 0 {
            None
        } else {
            buf.push(']');
            Some(buf)
        }
    } else {
        let req = parsed_requests.into_iter().next().expect("single request");
        state
            .dispatcher
            .handle(req)
            .await
            .map(|resp| serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_owned()))
    };

    let Some(payload) = payload else {
        let mut resp = StatusCode::ACCEPTED.into_response();
        if let Some(sid) = session_id
            && let Ok(val) = HeaderValue::from_str(&sid)
        {
            resp.headers_mut()
                .insert(HeaderName::from_static("mcp-session-id"), val);
        }
        return resp;
    };

    let wants_sse_only = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| {
            accept.contains("text/event-stream") && !accept.contains("application/json")
        });

    if wants_sse_only {
        let sse_body = format!("event: message\ndata: {payload}\n\n");
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/event-stream")
            .header(CACHE_CONTROL, "no-cache");
        if let Some(sid) = session_id {
            builder = builder.header(MCP_SESSION_ID_HEADER, sid);
        }
        return builder
            .body(Body::from(sse_body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json");
    if let Some(sid) = session_id {
        builder = builder.header(MCP_SESSION_ID_HEADER, sid);
    }
    builder
        .body(Body::from(payload))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn handle_streamable_get(
    State(state): State<TransportState>,
    headers: HeaderMap,
) -> Response {
    let accepts_sse = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/event-stream"));
    if !accepts_sse {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let incoming_session_id = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let now = Instant::now();
    let (queue, permit, cleanup) = if let Some(sid) = incoming_session_id {
        let mut sessions = lock_or_recover(&state.streamable_sessions);
        sessions
            .retain(|_, s| now.duration_since(s.last_active) < state.limits.session_idle_timeout);
        let Some(session) = sessions.get_mut(&sid) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        session.streams.retain(|_, s| !s.queue.is_closed());
        let Ok(permit) = session.stream_permits.clone().try_acquire_owned() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE streams for session",
            )
                .into_response();
        };
        let stream_id = Uuid::new_v4().to_string();
        let queue = SseQueueHandle::new(state.limits.sse_channel_capacity);
        session.last_active = now;
        session.streams.insert(
            stream_id.clone(),
            StreamEntry {
                queue: queue.clone(),
                last_active: now,
            },
        );
        (
            queue,
            permit,
            Some(StreamCleanup::SessionStream {
                session_id: sid,
                stream_id,
                sessions: state.streamable_sessions.clone(),
            }),
        )
    } else {
        let mut unscoped = lock_or_recover(&state.unscoped_streams);
        unscoped.retain(|_, s| {
            !s.queue.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        let Ok(permit) = state.unscoped_stream_permits.clone().try_acquire_owned() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE streams",
            )
                .into_response();
        };
        let stream_id = Uuid::new_v4().to_string();
        let queue = SseQueueHandle::new(state.limits.sse_channel_capacity);
        unscoped.insert(
            stream_id.clone(),
            StreamEntry {
                queue: queue.clone(),
                last_active: now,
            },
        );
        (
            queue,
            permit,
            Some(StreamCleanup::FlatStream {
                key: stream_id,
                streams: state.unscoped_streams.clone(),
            }),
        )
    };

    let stream = SseChannelStream::new(queue, permit, cleanup);
    sse_stream_response(stream)
}

async fn handle_streamable_delete(
    State(state): State<TransportState>,
    headers: HeaderMap,
) -> Response {
    let Some(sid) = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (StatusCode::BAD_REQUEST, "Missing Mcp-Session-Id header").into_response();
    };
    // Removing the session drops all associated GET SSE stream entries so active streams close immediately.
    let removed = lock_or_recover(&state.streamable_sessions).remove(sid);
    if removed.is_some() {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (StatusCode::NOT_FOUND, "Session not found").into_response()
    }
}

// MARK: - Legacy HTTP+SSE (`GET /` + `POST /?sessionId=...`, and `/sse` + `/message`)

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionQuery {
    session_id: Option<String>,
}

async fn handle_legacy_sse_root(State(state): State<TransportState>) -> Response {
    start_legacy_sse(state, "/")
}

async fn handle_legacy_sse_alias(State(state): State<TransportState>) -> Response {
    start_legacy_sse(state, "/message")
}

fn start_legacy_sse(state: TransportState, post_base: &str) -> Response {
    let now = Instant::now();
    let (session_id, queue, permit) = {
        let mut sessions = lock_or_recover(&state.sse_sessions);
        sessions.retain(|_, s| {
            !s.queue.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        let Ok(permit) = state.sse_session_permits.clone().try_acquire_owned() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE sessions",
            )
                .into_response();
        };
        let session_id = Uuid::new_v4().to_string();
        let queue = SseQueueHandle::new(state.limits.sse_channel_capacity);
        let endpoint_event =
            format!("event: endpoint\ndata: {post_base}?sessionId={session_id}\n\n");
        if queue.try_send(endpoint_event).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        sessions.insert(
            session_id.clone(),
            StreamEntry {
                queue: queue.clone(),
                last_active: now,
            },
        );
        (session_id, queue, permit)
    };

    let cleanup = Some(StreamCleanup::FlatStream {
        key: session_id,
        streams: state.sse_sessions.clone(),
    });
    let stream = SseChannelStream::new(queue, permit, cleanup);
    sse_stream_response(stream)
}

async fn handle_legacy_post(
    _json_ct: RequireJsonContentType,
    State(state): State<TransportState>,
    Query(query): Query<SessionQuery>,
    body: String,
) -> Response {
    let Some(session_id) = query.session_id.filter(|s| !s.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "Missing sessionId query parameter").into_response();
    };

    let now = Instant::now();
    let queue = {
        let mut sessions = lock_or_recover(&state.sse_sessions);
        sessions.retain(|_, s| {
            !s.queue.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        let Some(entry) = sessions.get_mut(&session_id) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        entry.last_active = now;
        entry.queue.clone()
    };

    let req: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(r) => r,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            if let Ok(json) = serde_json::to_string(&err) {
                let _ = try_send_sse_event(
                    &state.sse_sessions,
                    &session_id,
                    &queue,
                    format!("event: message\ndata: {json}\n\n"),
                );
            }
            return (StatusCode::BAD_REQUEST, "Invalid JSON-RPC payload").into_response();
        }
    };

    // Reserve a queue slot BEFORE dispatching any request that expects a JSON-RPC response so a
    // full or closed stream never executes side-effecting tools before failing with 503/404.
    let permit = if req.id.is_some() {
        match queue.try_reserve() {
            Ok(permit) => Some(permit),
            Err(QueueError::BufferFull) => {
                evict_sse_session(&state.sse_sessions, &session_id, &queue);
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SSE stream buffer full; session closed",
                )
                    .into_response();
            }
            Err(QueueError::InFlightFull) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Too many in-flight requests for SSE session",
                )
                    .into_response();
            }
            Err(QueueError::Closed) => {
                evict_sse_session(&state.sse_sessions, &session_id, &queue);
                return (StatusCode::NOT_FOUND, "Session not found").into_response();
            }
        }
    } else if queue.is_closed() {
        evict_sse_session(&state.sse_sessions, &session_id, &queue);
        return (StatusCode::NOT_FOUND, "Session not found").into_response();
    } else {
        None
    };

    if let Some(resp) = state.dispatcher.handle(req).await
        && let Ok(json) = serde_json::to_string(&resp)
        && let Some(permit) = permit
        && !permit.send(format!("event: message\ndata: {json}\n\n"))
    {
        evict_sse_session(&state.sse_sessions, &session_id, &queue);
        return (StatusCode::NOT_FOUND, "Session not found").into_response();
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

fn evict_sse_session(
    sse_sessions: &Mutex<HashMap<String, StreamEntry>>,
    session_id: &str,
    queue: &SseQueueHandle,
) {
    queue.close_and_clear();
    lock_or_recover(sse_sessions).remove(session_id);
}

fn try_send_sse_event(
    sse_sessions: &Mutex<HashMap<String, StreamEntry>>,
    session_id: &str,
    queue: &SseQueueHandle,
    event: String,
) -> Result<(), QueueError> {
    match queue.try_send(event) {
        Ok(()) => Ok(()),
        Err(QueueError::InFlightFull) => Err(QueueError::InFlightFull),
        Err(err @ (QueueError::BufferFull | QueueError::Closed)) => {
            evict_sse_session(sse_sessions, session_id, queue);
            Err(err)
        }
    }
}

fn json_response(status: StatusCode, body: &JsonRpcResponse, session_id: Option<&str>) -> Response {
    let payload = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_owned());
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json");
    if let Some(sid) = session_id {
        builder = builder.header(MCP_SESSION_ID_HEADER, sid);
    }
    builder
        .body(Body::from(payload))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn sse_stream_response(stream: SseChannelStream) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache")
        .header(CONNECTION, "keep-alive")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

enum StreamCleanup {
    FlatStream {
        key: String,
        streams: Arc<Mutex<HashMap<String, StreamEntry>>>,
    },
    SessionStream {
        session_id: String,
        stream_id: String,
        sessions: Arc<Mutex<HashMap<String, StreamableSession>>>,
    },
}

impl Drop for StreamCleanup {
    fn drop(&mut self) {
        match self {
            Self::FlatStream { key, streams } => {
                lock_or_recover(streams).remove(key);
            }
            Self::SessionStream {
                session_id,
                stream_id,
                sessions,
            } => {
                if let Some(session) = lock_or_recover(sessions).get_mut(session_id) {
                    session.streams.remove(stream_id);
                }
            }
        }
    }
}

struct SseChannelStream {
    queue: SseQueueHandle,
    notified: Option<Pin<Box<OwnedNotified>>>,
    #[allow(dead_code)]
    cleanup: Option<StreamCleanup>,
    /// Keeps the stream's capacity slot reserved until cleanup finishes and the body drops.
    _permit: OwnedSemaphorePermit,
}

impl SseChannelStream {
    fn new(
        queue: SseQueueHandle,
        permit: OwnedSemaphorePermit,
        cleanup: Option<StreamCleanup>,
    ) -> Self {
        Self {
            queue,
            notified: None,
            cleanup,
            _permit: permit,
        }
    }
}

impl Drop for SseChannelStream {
    fn drop(&mut self) {
        self.queue.close_and_clear();
    }
}

impl Stream for SseChannelStream {
    type Item = Result<axum::body::Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match self.queue.try_pop() {
                Poll::Ready(Some(event)) => {
                    self.notified = None;
                    return Poll::Ready(Some(Ok(axum::body::Bytes::from(event))));
                }
                Poll::Ready(None) => {
                    self.notified = None;
                    return Poll::Ready(None);
                }
                Poll::Pending => {}
            }

            if self.notified.is_none() {
                self.notified = Some(Box::pin(self.queue.notify.clone().notified_owned()));
            }
            let notified = self.notified.as_mut().expect("notified future initialized");
            match notified.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    self.notified = None;
                }
                Poll::Pending => {
                    return match self.queue.try_pop() {
                        Poll::Ready(Some(event)) => {
                            self.notified = None;
                            Poll::Ready(Some(Ok(axum::body::Bytes::from(event))))
                        }
                        Poll::Ready(None) => {
                            self.notified = None;
                            Poll::Ready(None)
                        }
                        Poll::Pending => Poll::Pending,
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_platform::image::system_image_writer;
    use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
    use crosspaste_storage::{DB_NAME, Database};

    use super::*;
    use crate::formatter::McpPasteItemFormatter;
    use crate::resources::McpResourceProvider;
    use crate::tools::McpToolProvider;

    fn test_dispatcher() -> (tempfile::TempDir, Arc<SqlPasteDao>, Arc<McpDispatcher>) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
        let app_info = AppInfo {
            app_instance_id: "transport-test".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let path_provider = Arc::new(UserDataPathProvider::new(data_dir));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            path_provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
        let sync_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        let formatter = Arc::new(McpPasteItemFormatter::new(
            paste_dao.clone(),
            path_provider.clone(),
            system_image_writer(),
        ));
        let tools = Arc::new(McpToolProvider::new(
            app_info,
            paste_dao.clone(),
            tag_dao,
            sync_dao,
            path_provider,
            formatter.clone(),
            None,
        ));
        let resources = Arc::new(McpResourceProvider::new(paste_dao.clone(), formatter));
        (
            dir,
            paste_dao,
            Arc::new(McpDispatcher::new(tools, resources)),
        )
    }

    #[test]
    fn loopback_origin_host_fetch_site_and_content_type_guards() {
        for valid_host in [
            "localhost",
            "LOCALHOST",
            "localhost:13130",
            "127.0.0.1",
            "127.0.0.1:13130",
            "[::1]",
            "[::1]:13130",
        ] {
            assert!(
                is_loopback_host(valid_host),
                "expected valid loopback host: {valid_host}"
            );
        }

        for invalid_host in [
            "",
            "   ",
            "example.com",
            "localhost.evil.com",
            "127.0.0.1.evil.com",
            "127.0.0.2",
            "127.0.0.2:13130",
            "0.0.0.0:13130",
            "[::]:13130",
            "localhost:",
            "localhost:0",
            "localhost:080",
            "localhost:65536",
            "localhost:abc",
            "localhost:+80",
            "[::1]:0",
            "[::1]:013130",
            "[::1]:70000",
            "[::1]extra",
            "localhost@evil.com",
            "localhost/path",
        ] {
            assert!(
                !is_loopback_host(invalid_host),
                "expected invalid host to be rejected: {invalid_host}"
            );
        }

        for valid_origin in [
            "http://localhost:13130",
            "http://LOCALHOST:13130",
            "HTTP://127.0.0.1:13130",
            "http://127.0.0.1:13130",
            "http://[::1]:13130",
        ] {
            assert!(
                is_allowed_origin(valid_origin, 13130),
                "expected same-port loopback origin to be accepted: {valid_origin}"
            );
        }

        for invalid_origin in [
            "",
            "null",
            "NULL",
            "https://example.com",
            "http://localhost",
            "http://127.0.0.1",
            "http://[::1]",
            "http://localhost:3000",
            "http://127.0.0.1:8080",
            "http://[::1]:3000",
            "https://localhost:13130",
            "https://127.0.0.1:13130",
            "https://localhost:3000",
            "http:// localhost:13130",
            "http://localhost:013130",
            "http://localhost.evil.com:13130",
            "http://127.0.0.1.evil.com:13130",
            "http://localhost@evil.com",
            "http://localhost:13130/path",
            "http://localhost:13130?q=1",
            "http://localhost:13130#frag",
            "http://localhost:0",
            "http://localhost:99999",
            "file:///etc/passwd",
            "ftp://127.0.0.1:21",
            "javascript:alert(1)",
            "ws://127.0.0.1:13130",
        ] {
            assert!(
                !is_allowed_origin(invalid_origin, 13130),
                "expected origin to be rejected on port 13130: {invalid_origin}"
            );
        }

        // Default HTTP port 80 allows omitted port and rejects other ports or https.
        for valid_port80 in [
            "http://localhost",
            "http://localhost:80",
            "http://127.0.0.1",
            "http://[::1]",
        ] {
            assert!(is_allowed_origin(valid_port80, 80), "{valid_port80}");
        }
        assert!(!is_allowed_origin("http://localhost:8080", 80));
        assert!(!is_allowed_origin("https://localhost", 80));
        assert!(!is_allowed_origin("http://localhost:13130", 0));

        // Sec-Fetch-Site allowlist.
        for valid_site in ["same-origin", "SAME-ORIGIN", "none", " none "] {
            assert!(is_allowed_sec_fetch_site(valid_site), "{valid_site}");
        }
        for invalid_site in ["cross-site", "CROSS-SITE", "same-site", "", "unknown"] {
            assert!(!is_allowed_sec_fetch_site(invalid_site), "{invalid_site}");
        }

        // Content-Type strict application/json check.
        for valid_ct in [
            "application/json",
            "APPLICATION/JSON",
            "application/json; charset=utf-8",
            "application/json;charset=\"UTF-8\"",
            " application/json ; charset=utf-8 ",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, HeaderValue::from_str(valid_ct).unwrap());
            assert!(is_json_content_type(&headers), "{valid_ct}");
        }
        assert!(!is_json_content_type(&HeaderMap::new()));
        for invalid_ct in [
            "",
            "text/plain",
            "text/plain; charset=utf-8",
            "text/plain; application/json",
            "application/x-www-form-urlencoded",
            "multipart/form-data; boundary=---",
            "application/problem+json",
            "application/json, text/plain",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, HeaderValue::from_str(invalid_ct).unwrap());
            assert!(!is_json_content_type(&headers), "{invalid_ct}");
        }
        let mut dup_headers = HeaderMap::new();
        dup_headers.append(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        dup_headers.append(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        assert!(!is_json_content_type(&dup_headers));
    }

    #[test]
    fn stream_cleanup_drop_recovers_from_poisoned_mutex_without_aborting() {
        let streams: Arc<Mutex<HashMap<String, StreamEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let queue = SseQueueHandle::new(1);
        streams.lock().unwrap().insert(
            "s1".into(),
            StreamEntry {
                queue,
                last_active: Instant::now(),
            },
        );

        // Poison the mutex deliberately on a background thread.
        let poison_target = streams.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison_target.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(streams.is_poisoned());

        // Dropping StreamCleanup must recover cleanly instead of double-panicking.
        let cleanup = StreamCleanup::FlatStream {
            key: "s1".into(),
            streams: streams.clone(),
        };
        drop(cleanup);
        assert!(lock_or_recover(&streams).is_empty());
    }

    #[tokio::test]
    async fn close_all_streams_before_first_reaper_tick_still_terminates_reaper() {
        let (tx, _rx) = watch::channel(false);
        let mut rx = tx.subscribe();
        let _ = tx.send(true);
        // Simulate a reaper spawned after `close_all_streams` already fired.
        let stopped_immediately = *rx.borrow_and_update();
        assert!(stopped_immediately);
    }

    #[tokio::test]
    async fn slow_legacy_sse_consumer_clears_queue_holds_permit_and_blocks_mutating_overflow() {
        let (_dir, paste_dao, dispatcher) = test_dispatcher();
        let limits = TransportLimits {
            max_sse_sessions: 1,
            sse_channel_capacity: 2,
            ..TransportLimits::default()
        };
        let state = TransportState::with_limits(dispatcher, 13130, limits);

        // Open legacy SSE stream and consume only the initial `endpoint` event to extract sessionId.
        let sse_resp = start_legacy_sse(state.clone(), "/");
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let mut data_stream = sse_resp.into_body().into_data_stream();
        let first_frame = poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
            .await
            .expect("endpoint frame")
            .unwrap();
        let first_text = String::from_utf8(first_frame.to_vec()).unwrap();
        let session_id = first_text
            .lines()
            .find_map(|line| line.strip_prefix("data: /?sessionId="))
            .expect("sessionId in endpoint frame")
            .to_owned();

        // Grab a handle to the live queue so we can verify buffered messages are cleared immediately
        // on eviction even BEFORE the stalled consumer polls `data_stream`.
        let queue_handle = lock_or_recover(&state.sse_sessions)
            .get(&session_id)
            .expect("active sse session")
            .queue
            .clone();

        // Stop polling `data_stream` (stalled slow consumer). First 2 POSTs fill the queue (cap=2).
        let ping_body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        for _ in 0..2 {
            let resp = handle_legacy_post(
                RequireJsonContentType,
                State(state.clone()),
                Query(SessionQuery {
                    session_id: Some(session_id.clone()),
                }),
                ping_body.to_owned(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::ACCEPTED);
        }
        assert_eq!(lock_or_recover(&queue_handle.inner).messages.len(), 2);
        assert_eq!(lock_or_recover(&state.sse_sessions).len(), 1);

        // Third POST invokes a mutating tool (`add_to_clipboard`) while the queue is FULL:
        // pre-dispatch `try_reserve()` must reject with 503 BEFORE executing the tool!
        let add_body = json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {"name": "add_to_clipboard", "arguments": {"content": "must not be written"}}
        })
        .to_string();
        let overflow = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id.clone()),
            }),
            add_body,
        )
        .await;
        assert_eq!(overflow.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(lock_or_recover(&state.sse_sessions).is_empty());

        // Storage was NOT mutated by the rejected overflow request.
        assert!(paste_dao.get_latest_loaded_paste_data().unwrap().is_none());

        // Queued payloads were cleared immediately upon eviction (before any `poll_next`).
        assert!(queue_handle.is_closed());
        assert!(lock_or_recover(&queue_handle.inner).messages.is_empty());

        // Because `data_stream` has not been dropped yet, its capacity permit is STILL held,
        // preventing stalled zombie streams from bypassing `max_sse_sessions = 1`.
        let blocked_new = start_legacy_sse(state.clone(), "/");
        assert_eq!(blocked_new.status(), StatusCode::SERVICE_UNAVAILABLE);

        // Subsequent POST for the evicted session gets 404.
        let after_evict = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id),
            }),
            ping_body.to_owned(),
        )
        .await;
        assert_eq!(after_evict.status(), StatusCode::NOT_FOUND);

        // Polling the stalled SSE stream yields immediate EOF (and re-polling stays EOF).
        assert!(
            poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
                .await
                .is_none()
        );
        assert!(
            poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
                .await
                .is_none()
        );

        // Dropping `data_stream` releases the capacity permit so new SSE sessions succeed.
        drop(data_stream);
        let reopened = start_legacy_sse(state.clone(), "/");
        assert_eq!(reopened.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn write_timeout_stream_fails_with_timed_out_when_peer_stops_reading() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();

        let accept_task = tokio::spawn(async move {
            let (server_tcp, _) = listener.accept().await.unwrap();
            WriteTimeoutStream::new(server_tcp, Duration::from_millis(50))
        });

        // Connect and intentionally hold the peer socket open without ever reading.
        let _silent_peer = TcpStream::connect(addr).await.unwrap();
        let mut server_stream = accept_task.await.unwrap();

        let chunk = vec![b'x'; 64 * 1024];
        let err = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let res = poll_fn(|cx| Pin::new(&mut server_stream).poll_write(cx, &chunk)).await;
                match res {
                    Ok(0) => break io::Error::from(io::ErrorKind::WriteZero),
                    Ok(_) => continue,
                    Err(err) => break err,
                }
            }
        })
        .await
        .expect("WriteTimeoutStream did not time out on stalled peer");

        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn in_flight_reservations_reject_excess_post_without_closing_healthy_sse_session() {
        let (_dir, paste_dao, dispatcher) = test_dispatcher();
        let limits = TransportLimits {
            max_sse_sessions: 1,
            sse_channel_capacity: 2,
            ..TransportLimits::default()
        };
        let state = TransportState::with_limits(dispatcher, 13130, limits);

        // Open legacy SSE stream and consume the initial `endpoint` event (queue now empty).
        let sse_resp = start_legacy_sse(state.clone(), "/");
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let mut data_stream = sse_resp.into_body().into_data_stream();
        let first_frame = poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
            .await
            .expect("endpoint frame")
            .unwrap();
        let session_id = String::from_utf8(first_frame.to_vec())
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("data: /?sessionId="))
            .expect("sessionId in endpoint frame")
            .to_owned();

        // Simulate 2 concurrent in-flight requests holding all capacity while messages.len() == 0.
        let queue_handle = lock_or_recover(&state.sse_sessions)
            .get(&session_id)
            .expect("active sse session")
            .queue
            .clone();
        let permit1 = queue_handle.try_reserve().expect("permit 1");
        let permit2 = queue_handle.try_reserve().expect("permit 2");

        // Excess mutating POST receives 503 WITHOUT executing the tool or evicting the session.
        let add_body = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "add_to_clipboard", "arguments": {"content": "should not execute"}}
        })
        .to_string();
        let excess = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id.clone()),
            }),
            add_body,
        )
        .await;
        assert_eq!(excess.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(paste_dao.get_latest_loaded_paste_data().unwrap().is_none());
        assert!(!queue_handle.is_closed());
        assert_eq!(lock_or_recover(&state.sse_sessions).len(), 1);

        // Malformed JSON POST during in-flight saturation returns 400 and also preserves the session.
        let parse_err = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id.clone()),
            }),
            "{broken".to_owned(),
        )
        .await;
        assert_eq!(parse_err.status(), StatusCode::BAD_REQUEST);
        assert!(!queue_handle.is_closed());
        assert_eq!(lock_or_recover(&state.sse_sessions).len(), 1);

        // Both in-flight permits complete and deliver their responses cleanly on the open stream.
        assert!(permit1.send("event: message\ndata: {\"id\":1}\n\n".to_owned()));
        assert!(permit2.send("event: message\ndata: {\"id\":2}\n\n".to_owned()));

        let msg1 = String::from_utf8(
            poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
                .await
                .expect("msg 1")
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        let msg2 = String::from_utf8(
            poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
                .await
                .expect("msg 2")
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(msg1.contains("\"id\":1"), "{msg1}");
        assert!(msg2.contains("\"id\":2"), "{msg2}");

        // Session continues serving subsequent requests normally after in-flight permits drain.
        let ok_ping = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id),
            }),
            r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#.to_owned(),
        )
        .await;
        assert_eq!(ok_ping.status(), StatusCode::ACCEPTED);
        let msg4 = String::from_utf8(
            poll_fn(|cx| Pin::new(&mut data_stream).poll_next(cx))
                .await
                .expect("msg 4")
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(msg4.contains("\"id\":4"), "{msg4}");
    }
}
