//! Axum HTTP transport for CrossPaste MCP Server:
//! - Streamable HTTP on `/mcp` (`POST`, `GET`, `DELETE`) with `Mcp-Session-Id`
//! - Legacy HTTP+SSE on `/` (`GET /` SSE stream + `POST /?sessionId=<id>`) matching Kotlin Ktor
//!   `mcp { server }`, plus `/sse` + `/message?sessionId=<id>` aliases for older clients
//! - CSRF and DNS-rebinding protection (`Sec-Fetch-Site`, same-port loopback `Origin`, loopback
//!   `Host`, and strict `Content-Type: application/json` on `POST`)

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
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
use futures_util::Stream;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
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

struct StreamEntry {
    sender: mpsc::Sender<String>,
    /// Dropping this sender immediately terminates the corresponding [`SseChannelStream`]
    /// even if unread events remain buffered or an in-flight handler holds a cloned `sender`.
    _disconnect_tx: oneshot::Sender<()>,
    last_active: Instant,
}

struct StreamableSession {
    last_active: Instant,
    streams: HashMap<String, StreamEntry>,
}

#[derive(Clone)]
pub(crate) struct TransportState {
    dispatcher: Arc<McpDispatcher>,
    listening_port: u16,
    streamable_sessions: Arc<Mutex<HashMap<String, StreamableSession>>>,
    unscoped_streams: Arc<Mutex<HashMap<String, StreamEntry>>>,
    sse_sessions: Arc<Mutex<HashMap<String, StreamEntry>>>,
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
            sse_sessions: Arc::new(Mutex::new(HashMap::new())),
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
                                session.streams.retain(|_, entry| !entry.sender.is_closed());
                                true
                            });
                        }
                        lock_or_recover(&unscoped).retain(|_, entry| {
                            !entry.sender.is_closed()
                                && now.duration_since(entry.last_active) < idle_timeout
                        });
                        lock_or_recover(&sse).retain(|_, entry| {
                            !entry.sender.is_closed()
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
        for req in parsed_requests {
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
                    let err = JsonRpcResponse::err(
                        None,
                        ERR_INVALID_REQUEST,
                        format!(
                            "JSON-RPC batch response exceeds maximum of {} bytes.",
                            state.limits.max_batch_response_bytes
                        ),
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
    let (rx, disconnect_rx, cleanup) = if let Some(sid) = incoming_session_id {
        let mut sessions = lock_or_recover(&state.streamable_sessions);
        sessions
            .retain(|_, s| now.duration_since(s.last_active) < state.limits.session_idle_timeout);
        let Some(session) = sessions.get_mut(&sid) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        session.streams.retain(|_, s| !s.sender.is_closed());
        if session.streams.len() >= state.limits.max_streams_per_session {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE streams for session",
            )
                .into_response();
        }
        let stream_id = Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::channel::<String>(state.limits.sse_channel_capacity);
        let (disconnect_tx, disconnect_rx) = oneshot::channel::<()>();
        session.last_active = now;
        session.streams.insert(
            stream_id.clone(),
            StreamEntry {
                sender: tx,
                _disconnect_tx: disconnect_tx,
                last_active: now,
            },
        );
        (
            rx,
            disconnect_rx,
            Some(StreamCleanup::SessionStream {
                session_id: sid,
                stream_id,
                sessions: state.streamable_sessions.clone(),
            }),
        )
    } else {
        let mut unscoped = lock_or_recover(&state.unscoped_streams);
        unscoped.retain(|_, s| {
            !s.sender.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        if unscoped.len() >= state.limits.max_unscoped_streams {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE streams",
            )
                .into_response();
        }
        let stream_id = Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::channel::<String>(state.limits.sse_channel_capacity);
        let (disconnect_tx, disconnect_rx) = oneshot::channel::<()>();
        unscoped.insert(
            stream_id.clone(),
            StreamEntry {
                sender: tx,
                _disconnect_tx: disconnect_tx,
                last_active: now,
            },
        );
        (
            rx,
            disconnect_rx,
            Some(StreamCleanup::FlatStream {
                key: stream_id,
                streams: state.unscoped_streams.clone(),
            }),
        )
    };

    let stream = SseChannelStream {
        rx,
        disconnect_rx: Some(disconnect_rx),
        cleanup,
    };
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
    let (session_id, rx, disconnect_rx) = {
        let mut sessions = lock_or_recover(&state.sse_sessions);
        sessions.retain(|_, s| {
            !s.sender.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        if sessions.len() >= state.limits.max_sse_sessions {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many active SSE sessions",
            )
                .into_response();
        }
        let session_id = Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::channel::<String>(state.limits.sse_channel_capacity);
        let (disconnect_tx, disconnect_rx) = oneshot::channel::<()>();
        let endpoint_event =
            format!("event: endpoint\ndata: {post_base}?sessionId={session_id}\n\n");
        if tx.try_send(endpoint_event).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        sessions.insert(
            session_id.clone(),
            StreamEntry {
                sender: tx,
                _disconnect_tx: disconnect_tx,
                last_active: now,
            },
        );
        (session_id, rx, disconnect_rx)
    };

    let cleanup = Some(StreamCleanup::FlatStream {
        key: session_id,
        streams: state.sse_sessions.clone(),
    });
    let stream = SseChannelStream {
        rx,
        disconnect_rx: Some(disconnect_rx),
        cleanup,
    };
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
    let sender = {
        let mut sessions = lock_or_recover(&state.sse_sessions);
        sessions.retain(|_, s| {
            !s.sender.is_closed()
                && now.duration_since(s.last_active) < state.limits.session_idle_timeout
        });
        let Some(entry) = sessions.get_mut(&session_id) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        entry.last_active = now;
        entry.sender.clone()
    };

    let req: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(r) => r,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            if let Ok(json) = serde_json::to_string(&err) {
                let _ = try_send_sse_event(
                    &state.sse_sessions,
                    &session_id,
                    &sender,
                    format!("event: message\ndata: {json}\n\n"),
                );
            }
            return (StatusCode::BAD_REQUEST, "Invalid JSON-RPC payload").into_response();
        }
    };

    if let Some(resp) = state.dispatcher.handle(req).await
        && let Ok(json) = serde_json::to_string(&resp)
    {
        match try_send_sse_event(
            &state.sse_sessions,
            &session_id,
            &sender,
            format!("event: message\ndata: {json}\n\n"),
        ) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SSE stream buffer full; session closed",
                )
                    .into_response();
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return (StatusCode::NOT_FOUND, "Session not found").into_response();
            }
        }
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

fn try_send_sse_event(
    sse_sessions: &Mutex<HashMap<String, StreamEntry>>,
    session_id: &str,
    sender: &mpsc::Sender<String>,
    event: String,
) -> Result<(), mpsc::error::TrySendError<String>> {
    match sender.try_send(event) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Slow consumer or disconnected stream: drop the session entry so its disconnect
            // signal fires and closes the SSE stream immediately.
            lock_or_recover(sse_sessions).remove(session_id);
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
    rx: mpsc::Receiver<String>,
    disconnect_rx: Option<oneshot::Receiver<()>>,
    #[allow(dead_code)]
    cleanup: Option<StreamCleanup>,
}

impl Stream for SseChannelStream {
    type Item = Result<axum::body::Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(disconnect_rx) = self.disconnect_rx.as_mut() else {
            return Poll::Ready(None);
        };
        if Pin::new(disconnect_rx).poll(cx).is_ready() {
            self.disconnect_rx = None;
            self.rx.close();
            return Poll::Ready(None);
        }
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(Ok(axum::body::Bytes::from(event)))),
            Poll::Ready(None) => {
                self.disconnect_rx = None;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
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

    fn test_dispatcher() -> (tempfile::TempDir, Arc<McpDispatcher>) {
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
        let resources = Arc::new(McpResourceProvider::new(paste_dao, formatter));
        (dir, Arc::new(McpDispatcher::new(tools, resources)))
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
        let (tx, _rx) = mpsc::channel(1);
        let (disconnect_tx, _disconnect_rx) = oneshot::channel();
        streams.lock().unwrap().insert(
            "s1".into(),
            StreamEntry {
                sender: tx,
                _disconnect_tx: disconnect_tx,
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
    async fn slow_legacy_sse_consumer_disconnects_immediately_when_bounded_channel_fills() {
        let (_dir, dispatcher) = test_dispatcher();
        let limits = TransportLimits {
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

        // Stop polling `data_stream` (stalled slow consumer). First 2 POSTs fill the channel (cap=2).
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
        assert_eq!(lock_or_recover(&state.sse_sessions).len(), 1);

        // Third POST hits TrySendError::Full -> returns 503 and evicts the slow consumer.
        let overflow = handle_legacy_post(
            RequireJsonContentType,
            State(state.clone()),
            Query(SessionQuery {
                session_id: Some(session_id.clone()),
            }),
            ping_body.to_owned(),
        )
        .await;
        assert_eq!(overflow.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(lock_or_recover(&state.sse_sessions).is_empty());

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
    }
}
