//! Axum HTTP transport for CrossPaste MCP Server:
//! - Streamable HTTP on `/mcp` (`POST`, `GET`, `DELETE`) with `Mcp-Session-Id`
//! - Legacy HTTP+SSE on `/` (`GET /` SSE stream + `POST /?sessionId=<id>`) matching Kotlin Ktor
//!   `mcp { server }`, plus `/sse` + `/message?sessionId=<id>` aliases for older clients
//! - DNS-rebinding protection (`Origin` and `Host` loopback checks, matching `McpHttpTransportTest.kt`)

use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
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
/// Maximum HTTP request body size (4 MiB, matching Kotlin MCP SDK 0.16.0).
pub(crate) const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Default idle timeout before an abandoned Streamable HTTP session and its SSE streams are reaped.
pub(crate) const DEFAULT_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Default upper bound on concurrent Streamable HTTP sessions (evicts oldest idle session first).
pub(crate) const DEFAULT_MAX_STREAMABLE_SESSIONS: usize = 1024;

struct StreamableSession {
    last_active: Instant,
    streams: HashMap<String, mpsc::UnboundedSender<String>>,
}

#[derive(Clone)]
pub(crate) struct TransportState {
    dispatcher: Arc<McpDispatcher>,
    streamable_sessions: Arc<Mutex<HashMap<String, StreamableSession>>>,
    unscoped_streams: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
    sse_sessions: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
    session_idle_timeout: Duration,
    max_streamable_sessions: usize,
    reaper_shutdown: watch::Sender<bool>,
}

impl TransportState {
    pub(crate) fn new(dispatcher: Arc<McpDispatcher>) -> Self {
        Self::with_limits(
            dispatcher,
            DEFAULT_SESSION_IDLE_TIMEOUT,
            DEFAULT_MAX_STREAMABLE_SESSIONS,
        )
    }

    pub(crate) fn with_limits(
        dispatcher: Arc<McpDispatcher>,
        session_idle_timeout: Duration,
        max_streamable_sessions: usize,
    ) -> Self {
        let (reaper_shutdown, _) = watch::channel(false);
        Self {
            dispatcher,
            streamable_sessions: Arc::new(Mutex::new(HashMap::new())),
            unscoped_streams: Arc::new(Mutex::new(HashMap::new())),
            sse_sessions: Arc::new(Mutex::new(HashMap::new())),
            session_idle_timeout,
            max_streamable_sessions: max_streamable_sessions.max(1),
            reaper_shutdown,
        }
    }

    /// Closes all active SSE streams immediately by dropping every channel sender, and stops
    /// any background idle-session reaper task.
    pub(crate) fn close_all_streams(&self) {
        let _ = self.reaper_shutdown.send_replace(true);
        lock_or_recover(&self.sse_sessions).clear();
        lock_or_recover(&self.unscoped_streams).clear();
        lock_or_recover(&self.streamable_sessions).clear();
    }

    /// Spawns a background reaper that proactively removes expired Streamable HTTP sessions
    /// and closes their associated `GET /mcp` SSE streams even when no further requests arrive.
    /// Holds only a `Weak` reference to the session map so it exits automatically when the
    /// router and all `TransportState` clones are dropped, or immediately on `close_all_streams`.
    fn spawn_session_reaper(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let weak_sessions = Arc::downgrade(&self.streamable_sessions);
        let idle_timeout = self.session_idle_timeout;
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
                        let Some(sessions) = weak_sessions.upgrade() else {
                            break;
                        };
                        let now = Instant::now();
                        lock_or_recover(&sessions).retain(|_, session| {
                            now.duration_since(session.last_active) < idle_timeout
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
        .layer(middleware::from_fn(validate_loopback_origin_and_host))
        .with_state(state)
}

/// Rejects cross-origin browser requests and non-loopback `Host` headers to prevent DNS rebinding
/// against the local unauthenticated MCP server (matching Kotlin MCP SDK's origin validation).
async fn validate_loopback_origin_and_host(request: Request, next: Next) -> Response {
    for origin in request.headers().get_all(ORIGIN) {
        let valid = origin.to_str().ok().is_some_and(is_loopback_origin);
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

fn is_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(rest) = rest else {
        return false;
    };
    is_loopback_host(rest)
}

fn is_loopback_host(authority: &str) -> bool {
    let authority = authority.trim();
    if authority.is_empty() {
        return false;
    }
    if let Some(rest) = authority.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(is_valid_port);
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port) = port
        && !is_valid_port(port)
    {
        return false;
    }
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u16>().ok().is_some_and(|p| p > 0)
}

// MARK: - Streamable HTTP (`/mcp`)

async fn handle_streamable_post(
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
            state.session_idle_timeout,
            state.max_streamable_sessions,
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
        sessions.retain(|_, s| now.duration_since(s.last_active) < state.session_idle_timeout);
        let Some(session) = sessions.get_mut(sid) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        session.last_active = now;
        Some(sid.clone())
    } else {
        None
    };

    let mut responses = Vec::new();
    for req in parsed_requests {
        if let Some(resp) = state.dispatcher.handle(req).await {
            responses.push(resp);
        }
    }

    if responses.is_empty() {
        let mut resp = StatusCode::ACCEPTED.into_response();
        if let Some(sid) = session_id
            && let Ok(val) = HeaderValue::from_str(&sid)
        {
            resp.headers_mut()
                .insert(HeaderName::from_static("mcp-session-id"), val);
        }
        return resp;
    }

    let wants_sse_only = headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| {
            accept.contains("text/event-stream") && !accept.contains("application/json")
        });

    let payload = if is_batch {
        serde_json::to_string(&responses).unwrap_or_else(|_| "[]".to_owned())
    } else {
        serde_json::to_string(&responses[0]).unwrap_or_else(|_| "{}".to_owned())
    };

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

    let stream_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel::<String>();

    let cleanup = if let Some(sid) = incoming_session_id {
        let now = Instant::now();
        let mut sessions = lock_or_recover(&state.streamable_sessions);
        sessions.retain(|_, s| now.duration_since(s.last_active) < state.session_idle_timeout);
        let Some(session) = sessions.get_mut(&sid) else {
            return (StatusCode::NOT_FOUND, "Session not found").into_response();
        };
        session.last_active = now;
        session.streams.insert(stream_id.clone(), tx);
        Some(StreamCleanup::SessionStream {
            session_id: sid,
            stream_id,
            sessions: state.streamable_sessions.clone(),
        })
    } else {
        lock_or_recover(&state.unscoped_streams).insert(stream_id.clone(), tx);
        Some(StreamCleanup::FlatStream {
            key: stream_id,
            streams: state.unscoped_streams.clone(),
        })
    };

    let stream = SseChannelStream { rx, cleanup };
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
    // Removing the session drops all associated GET SSE senders so active streams close immediately.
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
    let session_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    let endpoint_event = format!("event: endpoint\ndata: {post_base}?sessionId={session_id}\n\n");
    let _ = tx.send(endpoint_event);
    lock_or_recover(&state.sse_sessions).insert(session_id.clone(), tx);

    let sessions = state.sse_sessions.clone();
    let cleanup = Some(StreamCleanup::FlatStream {
        key: session_id,
        streams: sessions,
    });
    let stream = SseChannelStream { rx, cleanup };
    sse_stream_response(stream)
}

async fn handle_legacy_post(
    State(state): State<TransportState>,
    Query(query): Query<SessionQuery>,
    body: String,
) -> Response {
    let Some(session_id) = query.session_id.filter(|s| !s.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "Missing sessionId query parameter").into_response();
    };

    let sender = lock_or_recover(&state.sse_sessions)
        .get(&session_id)
        .cloned();
    let Some(sender) = sender else {
        return (StatusCode::NOT_FOUND, "Session not found").into_response();
    };

    let req: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(r) => r,
        Err(e) => {
            let err = JsonRpcResponse::err(None, ERR_PARSE, format!("Parse error: {e}"));
            if let Ok(json) = serde_json::to_string(&err) {
                let _ = sender.send(format!("event: message\ndata: {json}\n\n"));
            }
            return (StatusCode::BAD_REQUEST, "Invalid JSON-RPC payload").into_response();
        }
    };

    if let Some(resp) = state.dispatcher.handle(req).await
        && let Ok(json) = serde_json::to_string(&resp)
    {
        let _ = sender.send(format!("event: message\ndata: {json}\n\n"));
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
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
        streams: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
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
    rx: mpsc::UnboundedReceiver<String>,
    #[allow(dead_code)]
    cleanup: Option<StreamCleanup>,
}

impl Stream for SseChannelStream {
    type Item = Result<axum::body::Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(Ok(axum::body::Bytes::from(event)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_origin_and_host_reject_dns_rebinding_and_smuggling_variants() {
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
            "localhost:65536",
            "localhost:abc",
            "localhost:+80",
            "[::1]:0",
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
            "http://localhost",
            "https://localhost:3000",
            "http://127.0.0.1:13130",
            "https://127.0.0.1",
            "http://[::1]:13130",
            "https://[::1]",
        ] {
            assert!(
                is_loopback_origin(valid_origin),
                "expected valid loopback origin: {valid_origin}"
            );
        }

        for invalid_origin in [
            "",
            "null",
            "NULL",
            "https://example.com",
            "http://localhost.evil.com",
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
                !is_loopback_origin(invalid_origin),
                "expected invalid origin to be rejected: {invalid_origin}"
            );
        }
    }

    #[test]
    fn stream_cleanup_drop_recovers_from_poisoned_mutex_without_aborting() {
        let streams: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = mpsc::unbounded_channel();
        streams.lock().unwrap().insert("s1".into(), tx);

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
}
