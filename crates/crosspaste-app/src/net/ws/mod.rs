//! Authenticated Kotlin WebSocket connections, clipboard delivery, and file pulls from
//! browser extensions.

mod authentication;
mod delivery;
mod frames;
mod session_manager;

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;

pub(crate) use delivery::is_ws_payload_too_large;
#[cfg(test)]
pub(crate) use delivery::{WS_NO_SYNC_HANDLER_ERROR, WS_PASTE_INGESTION_FAILED_ERROR};
pub use session_manager::{PeerNotice, SessionChange, WsSessionManager};

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::{Engine, engine::general_purpose::STANDARD};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::net::ws::{
    WS_MAX_PAYLOAD_CHUNK_COUNT, WsAuthChallenge, WsAuthProof, WsEnvelopeHeader, capability,
    message_type,
};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::{SecureMessageProcessor, random_bytes};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::device::is_same_app_instance_id;
use crate::net::HostAndPort;
use crate::net::sync_api::MAX_TRANSPORT_VERSION;
use crate::net::tls::{TransportContext, build_pinned_client_config, tls_server_name};
use crate::secure::SecureStore;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;

pub type WsReceiveFuture<'a> =
    Pin<Box<dyn Future<Output = std::result::Result<(), Code>> + Send + 'a>>;

/// Inbound live non-file paste receiver invoked by an authenticated WebSocket session.
pub trait WsLivePasteHandler: Send + Sync {
    fn receive_live_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a>;
}

/// Inbound live file-paste receiver invoked by an authenticated WebSocket session.
pub trait WsLiveFilePasteHandler: Send + Sync {
    fn receive_live_file_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a>;
}

/// An inbound live paste (non-file or file) delivered over an authenticated WebSocket session,
/// paired with a oneshot responder for the session's `PASTE_PUSH_ACK` / `ERROR`.
pub struct WsInboundPaste {
    pub peer: String,
    pub paste: PasteData,
    pub relay_seen: Vec<String>,
    pub reply: oneshot::Sender<std::result::Result<(), Code>>,
}

/// Channel-backed inbound WebSocket paste handler implementing both [`WsLivePasteHandler`] and
/// [`WsLiveFilePasteHandler`]. Passing this handle into [`WsClientConnector`] breaks construction
/// cycles between `WsClientConnector`, `SyncManager`, `PasteSyncService`, and `PastePullService`.
#[derive(Clone)]
pub struct WsInboundPasteChannel {
    tx: mpsc::UnboundedSender<WsInboundPaste>,
}

impl WsInboundPasteChannel {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<WsInboundPaste>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Self { tx }), rx)
    }
}

impl WsLivePasteHandler for WsInboundPasteChannel {
    fn receive_live_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(WsInboundPaste {
                peer,
                paste,
                relay_seen,
                reply: reply_tx,
            })
            .map_err(|_| Code::NOT_FOUND_API)?;
            reply_rx.await.unwrap_or(Err(Code::SYNC_PASTE_ERROR))
        })
    }
}

impl WsLiveFilePasteHandler for WsInboundPasteChannel {
    fn receive_live_file_paste<'a>(
        &'a self,
        peer: String,
        paste: PasteData,
        relay_seen: Vec<String>,
    ) -> WsReceiveFuture<'a> {
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(WsInboundPaste {
                peer,
                paste,
                relay_seen,
                reply: reply_tx,
            })
            .map_err(|_| Code::SYNC_PASTE_NOT_FOUND_RESOURCE)?;
            reply_rx.await.unwrap_or(Err(Code::SYNC_PASTE_ERROR))
        })
    }
}

/// Spawns a background dispatcher that routes [`WsInboundPaste`] messages from `rx` to
/// `paste_sync` (non-file) or `file_pull` (file) concurrently, stopping cleanly and joining all
/// active tasks when the returned stop signal fires.
pub fn spawn_ws_inbound_paste_dispatcher(
    mut rx: mpsc::UnboundedReceiver<WsInboundPaste>,
    paste_sync: Arc<dyn WsLivePasteHandler>,
    file_pull: Arc<dyn WsLiveFilePasteHandler>,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (stop_tx, mut stop_rx) = oneshot::channel();
    let handle = tokio::spawn(async move {
        let mut active = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                Some(_) = active.join_next(), if !active.is_empty() => {}
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    let paste_sync = paste_sync.clone();
                    let file_pull = file_pull.clone();
                    active.spawn(async move {
                        let result = if msg.paste.is_file_type() {
                            file_pull
                                .receive_live_file_paste(msg.peer, msg.paste, msg.relay_seen)
                                .await
                        } else {
                            paste_sync
                                .receive_live_paste(msg.peer, msg.paste, msg.relay_seen)
                                .await
                        };
                        let _ = msg.reply.send(result);
                    });
                }
            }
        }
        active.shutdown().await;
    });
    (stop_tx, handle)
}

use authentication::{
    CLIENT_PROOF, SERVER_PROOF, VERSION, WsAuthenticationContext, handshake_payload,
};
use delivery::{OUTGOING_CAPACITY, PendingRequests, SessionCapabilities};
use frames::{
    ClientSocket, ClientStream, EnvelopeReader, FRAME_LIMIT, KeepAlive, KeepAliveEvent, Socket,
    read_envelope, write_envelope,
};
use session_manager::{Connection, SessionActivity, SessionDirection};

const PATH: &str = "/ws/sync";
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);
/// Per-session inbound business message payload budget (Kotlin `WS_MAX_PENDING_PAYLOAD_BYTES`).
pub const WS_MAX_PENDING_PAYLOAD_BYTES: usize =
    crosspaste_core::net::ws::WS_MAX_PAYLOAD_SIZE as usize;
/// Per-session inbound business message count cap (Kotlin `WS_MAX_PENDING_MESSAGES`).
pub const WS_MAX_PENDING_MESSAGES: usize = 256;
/// RFC 6455 close code 1013 (`TRY_AGAIN_LATER`).
pub const CLOSE_CODE_TRY_AGAIN_LATER: u16 = 1013;

#[derive(Debug, Clone, Copy)]
struct InboundQueueLimits {
    max_bytes: usize,
    max_messages: usize,
}

impl Default for InboundQueueLimits {
    fn default() -> Self {
        Self {
            max_bytes: WS_MAX_PENDING_PAYLOAD_BYTES,
            max_messages: WS_MAX_PENDING_MESSAGES,
        }
    }
}

struct InboundQueueBudgetState {
    pending_bytes: usize,
    pending_messages: usize,
    max_bytes: usize,
    max_messages: usize,
}

struct InboundQueueBudget {
    state: Mutex<InboundQueueBudgetState>,
}

impl InboundQueueBudget {
    fn new(limits: InboundQueueLimits) -> Self {
        Self {
            state: Mutex::new(InboundQueueBudgetState {
                pending_bytes: 0,
                pending_messages: 0,
                max_bytes: limits.max_bytes,
                max_messages: limits.max_messages,
            }),
        }
    }

    fn try_reserve(&self, payload_bytes: usize) -> bool {
        let mut state = crate::concurrency::lock(&self.state);
        if state.pending_messages >= state.max_messages
            || state.pending_bytes.saturating_add(payload_bytes) > state.max_bytes
        {
            false
        } else {
            state.pending_bytes += payload_bytes;
            state.pending_messages += 1;
            true
        }
    }

    fn release(&self, payload_bytes: usize) {
        let mut state = crate::concurrency::lock(&self.state);
        state.pending_bytes = state.pending_bytes.saturating_sub(payload_bytes);
        state.pending_messages = state.pending_messages.saturating_sub(1);
    }
}

struct BudgetReleaseGuard {
    budget: Arc<InboundQueueBudget>,
    payload_bytes: usize,
}

impl Drop for BudgetReleaseGuard {
    fn drop(&mut self) {
        self.budget.release(self.payload_bytes);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn is_control_or_response(kind: &str) -> bool {
    matches!(
        kind,
        message_type::HEARTBEAT
            | message_type::HEARTBEAT_ACK
            | message_type::NOTIFY_EXIT
            | message_type::NOTIFY_REMOVE
            | message_type::PASTE_PUSH_ACK
            | message_type::FILE_PULL_RESPONSE
            | message_type::ERROR
    )
}

type Result<T> = std::result::Result<T, WsError>;

#[derive(Debug)]
enum WsError {
    Transport(axum::BoxError),
    Json(serde_json::Error),
    Malformed(&'static str),
    Policy(&'static str),
    TryAgainLater(&'static str),
    TooLarge,
    Timeout,
    KeepAliveTimeout,
}

#[derive(Clone, Copy)]
enum Role {
    Initiator,
    Acceptor,
}

pub(crate) struct VerifiedEndpoint {
    socket: ClientSocket,
    is_tls: bool,
    auth: WsAuthenticationContext,
    capabilities: SessionCapabilities,
    received: Vec<(WsEnvelopeHeader, Vec<u8>)>,
    connection: Connection,
    stopped: oneshot::Receiver<()>,
}

struct SessionStart {
    capabilities: SessionCapabilities,
    is_tls: bool,
    direction: SessionDirection,
    replace_existing: bool,
    buffered: Vec<(WsEnvelopeHeader, Vec<u8>)>,
}

impl From<serde_json::Error> for WsError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(f),
            Self::Json(error) => error.fmt(f),
            Self::Malformed(reason) | Self::Policy(reason) | Self::TryAgainLater(reason) => {
                f.write_str(reason)
            }
            Self::TooLarge => f.write_str("WebSocket size limit exceeded"),
            Self::Timeout => f.write_str("WebSocket handshake or heartbeat timed out"),
            Self::KeepAliveTimeout => f.write_str("WebSocket transport keepalive timed out"),
        }
    }
}

#[derive(Clone)]
pub struct WsClientConnector {
    app: AppInfo,
    secure_store: Arc<SecureStore>,
    sessions: Arc<WsSessionManager>,
    paste_sync: Option<Arc<dyn WsLivePasteHandler>>,
    file_pull: Option<Arc<dyn WsLiveFilePasteHandler>>,
    inbound_queue_limits: InboundQueueLimits,
}

impl WsClientConnector {
    pub fn new(
        app: AppInfo,
        secure_store: Arc<SecureStore>,
        sessions: Arc<WsSessionManager>,
    ) -> Self {
        Self {
            app,
            secure_store,
            sessions,
            paste_sync: None,
            file_pull: None,
            inbound_queue_limits: InboundQueueLimits::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_inbound_queue_limits(
        mut self,
        max_bytes: usize,
        max_messages: usize,
    ) -> Self {
        self.inbound_queue_limits = InboundQueueLimits {
            max_bytes,
            max_messages,
        };
        self
    }

    /// Lets the sessions take file pastes from extensions, pulling the files back over them.
    pub fn with_file_pull<H: WsLiveFilePasteHandler + 'static>(
        mut self,
        file_pull: Arc<H>,
    ) -> Self {
        self.file_pull = Some(file_pull);
        self
    }

    pub fn with_paste_sync<H: WsLivePasteHandler + 'static>(mut self, paste_sync: Arc<H>) -> Self {
        self.paste_sync = Some(paste_sync);
        self
    }

    pub fn sessions(&self) -> &Arc<WsSessionManager> {
        &self.sessions
    }

    fn capabilities(&self) -> Vec<String> {
        if self.paste_sync.is_some() {
            capability::SUPPORTED
                .iter()
                .map(|name| (*name).into())
                .collect()
        } else {
            vec![capability::HEARTBEAT_ACK.into()]
        }
    }

    /// Kotlin `WsConnectionPolicy.shouldInitiate`: determines whether this device is the
    /// policy-preferred WebSocket initiator for `peer`.
    pub fn should_initiate_connection(&self, peer: &str, platform: &Platform) -> bool {
        let local = &self.app.app_instance_id;
        if is_same_app_instance_id(local, peer) {
            return false;
        }
        let local_weight = platform_weight(crate::platform_utils::platform());
        let remote_weight = platform_weight(platform);
        local_weight > remote_weight || (local_weight == remote_weight && local.as_str() < peer)
    }

    /// Initiates an outbound WebSocket connection immediately, bypassing the initiator
    /// preference check (used by the preferred side and by `SyncResolver`'s grace-period
    /// reverse-channel fallback).
    pub fn connect_now(&self, peer: &str, address: HostAndPort) {
        if is_same_app_instance_id(&self.app.app_instance_id, peer) {
            return;
        }
        self.connect_in_background(peer, address);
    }

    pub fn connect_after_heartbeat(&self, peer: &str, platform: &Platform, address: HostAndPort) {
        if self.should_initiate_connection(peer, platform) {
            self.connect_in_background(peer, address);
        }
    }

    /// Authenticate the candidate without replacing the current local session.
    pub(crate) async fn verify_endpoint(
        &self,
        peer: &str,
        address: &HostAndPort,
        processor: Arc<SecureMessageProcessor>,
    ) -> Option<VerifiedEndpoint> {
        if is_same_app_instance_id(&self.app.app_instance_id, peer) {
            return None;
        }
        let (connection, mut stopped) = self.sessions.reserve(peer.to_owned(), false)?;
        let proof = async {
            let (mut socket, is_tls) = self.open_socket(peer, address).await?;
            let (session_id, capabilities) = self
                .authenticate_server(&mut socket, peer, &processor)
                .await?;
            let mut auth = WsAuthenticationContext::new(
                session_id,
                self.app.app_instance_id.clone(),
                peer.to_owned(),
                processor,
            );
            // The server chooses the handshake nonce. Require a fresh signed reply tied to
            // our own request ID before trusting a new address. An empty paste push is
            // rejected before storage by both Kotlin and Rust.
            let request_id = uuid::Uuid::new_v4().to_string();
            let mut probe = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
            probe.request_id = Some(request_id.clone());
            send_envelope(&mut socket, &mut auth, probe, Vec::new(), false).await?;
            let mut received = Vec::new();
            let mut received_bytes = 0;
            while let Some((reply, payload)) =
                read_envelope(&mut socket, WS_MAX_PAYLOAD_CHUNK_COUNT).await?
            {
                if !auth.verify(&reply, &payload) {
                    return Err(WsError::Policy("Invalid discovery envelope authentication"));
                }
                if reply.request_id.as_deref() == Some(request_id.as_str()) {
                    if reply.kind != message_type::ERROR || reply.encrypted {
                        return Err(WsError::Policy("Invalid discovery proof"));
                    }
                    return Ok((socket, is_tls, auth, capabilities, received));
                }
                // Kotlin may begin normal traffic as soon as it registers the session.
                // Defer dispatch until the fresh reply has been verified.
                received_bytes += payload.len();
                if received.len() >= OUTGOING_CAPACITY
                    || received_bytes > crosspaste_core::net::ws::WS_MAX_PAYLOAD_SIZE as usize
                {
                    return Err(WsError::TooLarge);
                }
                received.push((reply, payload));
            }
            Err(WsError::Policy("Missing discovery proof"))
        };
        let verified = tokio::select! {
            _ = &mut stopped => return None,
            result = timeout(AUTH_TIMEOUT, proof) => result,
        };
        match verified {
            Ok(Ok((socket, is_tls, auth, capabilities, received))) => Some(VerifiedEndpoint {
                socket,
                is_tls,
                auth,
                capabilities,
                received,
                connection,
                stopped,
            }),
            Ok(Err(error)) => {
                tracing::debug!(peer, %address, %error, "Discovery verification failed");
                None
            }
            Err(_) => {
                tracing::debug!(peer, %address, "Discovery verification timed out");
                None
            }
        }
    }

    /// Reuse the socket that proved the endpoint, with its existing MAC sequences.
    pub(crate) fn use_verified_endpoint(&self, peer: &str, endpoint: VerifiedEndpoint) {
        let connector = self.clone();
        let peer = peer.to_owned();
        let VerifiedEndpoint {
            mut socket,
            is_tls,
            mut auth,
            capabilities,
            received,
            connection,
            mut stopped,
        } = endpoint;
        tokio::spawn(async move {
            let start = SessionStart {
                capabilities,
                is_tls,
                direction: SessionDirection::Outbound,
                replace_existing: false,
                buffered: received,
            };
            let result = tokio::select! {
                _ = &mut stopped => Ok(()),
                result = connector.run_session(&mut socket, &peer, &connection, &mut auth, start) => result,
            };
            finish_connection(&mut socket, &peer, result).await;
        });
    }

    fn connect_in_background(&self, peer: &str, address: HostAndPort) {
        let Some((connection, mut stopped)) = self.sessions.reserve(peer.to_owned(), true) else {
            return;
        };
        let connector = self.clone();
        let peer = peer.to_owned();
        tokio::spawn(async move {
            let result = tokio::select! {
                _ = &mut stopped => return,
                result = timeout(AUTH_TIMEOUT, connector.open(&peer, &address)) => result,
            };
            match result {
                Ok(Ok((socket, is_tls, processor))) => {
                    connector
                        .run(
                            socket,
                            is_tls,
                            &peer,
                            processor,
                            connection,
                            stopped,
                            Role::Initiator,
                        )
                        .await;
                }
                Ok(Err(error)) => tracing::debug!(%peer, %error, "WebSocket upgrade failed"),
                Err(_) => tracing::debug!(%peer, "WebSocket upgrade timed out"),
            }
        });
    }

    async fn open(
        &self,
        peer: &str,
        address: &HostAndPort,
    ) -> Result<(ClientSocket, bool, Arc<SecureMessageProcessor>)> {
        let processor = self
            .secure_store
            .get_message_processor(peer)
            .map_err(|_| WsError::Policy("WebSocket peer is not paired"))?;
        let (socket, is_tls) = self.open_socket(peer, address).await?;
        Ok((socket, is_tls, processor))
    }

    async fn open_socket(&self, peer: &str, address: &HostAndPort) -> Result<(ClientSocket, bool)> {
        let security = self
            .secure_store
            .get_peer_transport_security(peer)
            .map_err(|_| WsError::Policy("Failed to read peer TLS transport security"))?;
        let pinned_spki = match security {
            Some(entry) if entry.min_transport_version >= MAX_TRANSPORT_VERSION => {
                match entry.pinned_spki_sha256 {
                    Some(spki) => Some(spki),
                    None => {
                        return Err(WsError::Policy(
                            "Pinned TLS certificate missing for ratcheted peer",
                        ));
                    }
                }
            }
            Some(entry) => entry.pinned_spki_sha256,
            None => None,
        };

        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("appInstanceId", &self.app.app_instance_id)
            .append_pair("targetAppInstanceId", peer)
            .append_pair("authVersion", VERSION)
            .finish();
        let config = WebSocketConfig::default()
            .max_message_size(Some(FRAME_LIMIT))
            .max_frame_size(Some(FRAME_LIMIT));
        let dial_host = address
            .host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&address.host);
        let tcp = tokio::net::TcpStream::connect((dial_host, address.port))
            .await
            .map_err(|error| WsError::Transport(Box::new(error)))?;
        let _ = tcp.set_nodelay(true);

        if let Some(spki) = pinned_spki {
            let tls_config = build_pinned_client_config(spki, self.secure_store.tls_identity())
                .map_err(|error| WsError::Transport(Box::new(error)))?;
            let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_config));
            let tls_stream = connector
                .connect(tls_server_name(&address.host), tcp)
                .await
                .map_err(|error| WsError::Transport(Box::new(error)))?;
            let (socket, _) = tokio_tungstenite::client_async_with_config(
                format!("wss://{address}{PATH}?{query}"),
                ClientStream::Tls(Box::new(tls_stream)),
                Some(config),
            )
            .await
            .map_err(|error| WsError::Transport(Box::new(error)))?;
            Ok((socket, true))
        } else {
            let (socket, _) = tokio_tungstenite::client_async_with_config(
                format!("ws://{address}{PATH}?{query}"),
                ClientStream::Plain(tcp),
                Some(config),
            )
            .await
            .map_err(|error| WsError::Transport(Box::new(error)))?;
            Ok((socket, false))
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        mut socket: impl Socket,
        is_tls: bool,
        peer: &str,
        processor: Arc<SecureMessageProcessor>,
        connection: Connection,
        mut stopped: oneshot::Receiver<()>,
        role: Role,
    ) {
        let result = tokio::select! {
            _ = &mut stopped => Ok(()),
            result = self.authenticate_and_run(&mut socket, is_tls, peer, processor, &connection, role) => result,
        };
        finish_connection(&mut socket, peer, result).await;
    }

    fn ensure_transport_allowed(&self, peer: &str, is_tls: bool) -> Result<()> {
        if !is_tls
            && self
                .secure_store
                .peer_min_transport_version(peer)
                .is_ok_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            return Err(WsError::Policy(
                "Plaintext WebSocket rejected for TLS-ratcheted peer",
            ));
        }
        Ok(())
    }

    async fn authenticate_and_run(
        &self,
        socket: &mut impl Socket,
        is_tls: bool,
        peer: &str,
        processor: Arc<SecureMessageProcessor>,
        connection: &Connection,
        role: Role,
    ) -> Result<()> {
        self.ensure_transport_allowed(peer, is_tls)?;
        let (session_id, capabilities) = timeout(AUTH_TIMEOUT, async {
            match role {
                Role::Acceptor => self.authenticate_client(socket, peer, &processor).await,
                Role::Initiator => self.authenticate_server(socket, peer, &processor).await,
            }
        })
        .await
        .map_err(|_| WsError::Timeout)??;
        self.ensure_transport_allowed(peer, is_tls)?;
        tracing::debug!(%peer, "Authenticated WebSocket connected");
        let mut auth = WsAuthenticationContext::new(
            session_id,
            self.app.app_instance_id.clone(),
            peer.to_owned(),
            processor,
        );
        // A browser client can still be verifying AUTH_ACK when we finish the
        // handshake. Like Kotlin's acceptor, let the client send the first heartbeat.
        if matches!(role, Role::Initiator) {
            let mut pending = PendingRequests::default();
            let acknowledged = timeout(HEARTBEAT_TIMEOUT, async {
                send_heartbeat(socket, &mut auth, message_type::HEARTBEAT).await?;
                while let Some((header, payload)) =
                    read_envelope(socket, WS_MAX_PAYLOAD_CHUNK_COUNT).await?
                {
                    self.ensure_transport_allowed(peer, is_tls)?;
                    let is_ack = header.kind == message_type::HEARTBEAT_ACK;
                    self.handle_envelope(
                        socket,
                        &mut auth,
                        peer,
                        connection.id(),
                        &mut pending,
                        header,
                        payload,
                    )
                    .await?;
                    if is_ack {
                        return Ok::<_, WsError>(true);
                    }
                }
                Ok(false)
            })
            .await
            .map_err(|_| WsError::Timeout)??;
            if !acknowledged {
                return Ok(());
            }
            tracing::debug!(%peer, "Authenticated WebSocket heartbeat acknowledged");
        }
        let start = SessionStart {
            capabilities,
            is_tls,
            direction: match role {
                Role::Acceptor => SessionDirection::Inbound,
                Role::Initiator => SessionDirection::Outbound,
            },
            replace_existing: true,
            buffered: Vec::new(),
        };
        self.run_session(socket, peer, connection, &mut auth, start)
            .await
    }

    async fn run_session(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        connection: &Connection,
        auth: &mut WsAuthenticationContext,
        start: SessionStart,
    ) -> Result<()> {
        let mut pending = PendingRequests::default();
        let (outgoing, mut commands) = mpsc::channel(OUTGOING_CAPACITY);
        let activity = Arc::new(SessionActivity::default());
        // Subscribe before registering so a wake probe triggered after `Opened` (including
        // while buffered handshake messages are being dispatched) is never missed.
        let mut probe_rx = self.sessions.subscribe_probe();
        probe_rx.borrow_and_update();
        // Reject plaintext registration once the peer has ratcheted to Protocol v4 TLS.
        self.ensure_transport_allowed(peer, start.is_tls)?;
        // Discovery must preserve a normal session that connected during its probe, and
        // simultaneous opposite-direction handshakes defer to the lexicographically larger ID.
        if !connection.register(
            start.capabilities,
            outgoing,
            activity.clone(),
            start.is_tls,
            start.direction,
            auth.session_id().to_owned(),
            start.replace_existing,
        ) {
            return Ok(());
        }
        // Re-check after registration under mutual exclusion with `close_plaintext_peer`: if a
        // concurrent TLS bootstrap ratcheted this peer and swept existing plaintext sessions just
        // before `register` acquired the session lock, close this plaintext session immediately
        // before exchanging any business frames.
        if self.ensure_transport_allowed(peer, start.is_tls).is_err() {
            self.sessions.close_session_if_id(peer, connection.id());
            return Err(WsError::Policy(
                "Plaintext WebSocket closed after concurrent Protocol v4 ratchet",
            ));
        }
        let mut socket = KeepAlive::new(socket);

        // Decouple lightweight control/response frames from slower business messages (Kotlin
        // `dispatchWsSessionMessages`, #5345/#5346). Control and response frames run inline on
        // the receive loop; business messages run serially in FIFO order on a per-session worker
        // bounded by byte and message budgets so overflowing peers are closed with 1013.
        let budget = Arc::new(InboundQueueBudget::new(self.inbound_queue_limits));
        let (work_tx, mut work_rx) = mpsc::unbounded_channel::<(WsEnvelopeHeader, Vec<u8>)>();
        let (worker_reply_tx, mut worker_reply_rx) =
            mpsc::unbounded_channel::<(WsEnvelopeHeader, Vec<u8>)>();
        let _worker = {
            let connector = self.clone();
            let processor = auth.shared_processor();
            let peer_owned = peer.to_owned();
            let worker_budget = budget.clone();
            AbortOnDrop(tokio::spawn(async move {
                while let Some((header, payload)) = work_rx.recv().await {
                    let _release = BudgetReleaseGuard {
                        budget: worker_budget.clone(),
                        payload_bytes: payload.len(),
                    };
                    if let Some(reply) = connector
                        .handle_business_message(&processor, &peer_owned, header, payload)
                        .await
                    {
                        let _ = worker_reply_tx.send(reply);
                    }
                }
            }))
        };

        let mut reader = EnvelopeReader::default();
        let mut sending = None::<delivery::SendingPaste>;
        let mut responses = VecDeque::new();
        let mut probe_open = true;

        for (header, payload) in start.buffered {
            if is_control_or_response(&header.kind) {
                if let Some(reply) = self.dispatch_control_or_response(
                    peer,
                    connection.id(),
                    &mut pending,
                    header,
                    payload,
                ) {
                    send_envelope(&mut socket, auth, reply.0, reply.1, false).await?;
                }
            } else {
                queue_business_message(
                    peer,
                    &budget,
                    &self.inbound_queue_limits,
                    &work_tx,
                    header,
                    payload,
                )?;
            }
        }

        enum LoopEvent {
            KeepAlive(KeepAliveEvent),
            WorkerReply((WsEnvelopeHeader, Vec<u8>)),
            SendNextChunk,
        }

        loop {
            let event = tokio::select! {
                event = socket.next() => LoopEvent::KeepAlive(event?),
                changed = probe_rx.changed(), if probe_open => {
                    if changed.is_ok() {
                        probe_rx.borrow_and_update();
                        socket.probe_now().await?;
                    } else {
                        probe_open = false;
                    }
                    continue;
                }
                Some(reply) = worker_reply_rx.recv() => LoopEvent::WorkerReply(reply),
                // Drain the wire between frames even when both peers are sending
                // a large paste. Only this task writes and assigns MAC sequences.
                _ = tokio::task::yield_now(), if sending.is_some() => LoopEvent::SendNextChunk,
                command = commands.recv(), if sending.is_none() => {
                    let Some(command) = command else { return Ok(()); };
                    sending = pending.prepare(auth, command).await?;
                    continue;
                }
            };
            match event {
                LoopEvent::KeepAlive(KeepAliveEvent::Tick) => socket.probe().await?,
                LoopEvent::KeepAlive(KeepAliveEvent::Pong) => activity.record_inbound(),
                LoopEvent::KeepAlive(KeepAliveEvent::Message(None | Some(Message::Close(_)))) => {
                    return reader.finish();
                }
                LoopEvent::KeepAlive(KeepAliveEvent::Message(Some(frame))) => {
                    if let Some((header, payload)) =
                        reader.push(frame, WS_MAX_PAYLOAD_CHUNK_COUNT)?
                    {
                        if !auth.verify(&header, &payload) {
                            return Err(WsError::Policy(
                                "invalid WebSocket message authentication",
                            ));
                        }
                        activity.record_inbound();
                        if is_control_or_response(&header.kind) {
                            if let Some(response) = self.dispatch_control_or_response(
                                peer,
                                connection.id(),
                                &mut pending,
                                header,
                                payload,
                            ) {
                                enqueue_response(&mut responses, peer, response);
                            }
                        } else {
                            queue_business_message(
                                peer,
                                &budget,
                                &self.inbound_queue_limits,
                                &work_tx,
                                header,
                                payload,
                            )?;
                        }
                    } else {
                        // Intermediate frame of an in-progress chunked envelope proves the
                        // peer is actively streaming data across the socket.
                        activity.record_inbound();
                    }
                }
                LoopEvent::WorkerReply(reply) => {
                    enqueue_response(&mut responses, peer, reply);
                }
                LoopEvent::SendNextChunk => {
                    if let Some(batch) = &mut sending {
                        let is_data = batch.is_data_transfer();
                        let done = batch.send_next(&mut socket).await?;
                        if is_data {
                            activity.record_outbound_transfer();
                        }
                        if done {
                            pending.sent(sending.take().expect("completed outgoing paste"));
                        }
                    }
                }
            }
            if sending.is_none() {
                for (header, payload) in responses.drain(..) {
                    send_envelope(&mut socket, auth, header, payload, false).await?;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_envelope(
        &self,
        socket: &mut impl Socket,
        auth: &mut WsAuthenticationContext,
        peer: &str,
        session_id: u64,
        pending: &mut PendingRequests,
        header: WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> Result<()> {
        if let Some((header, payload)) = self
            .dispatch(auth, peer, session_id, pending, header, payload)
            .await?
        {
            send_envelope(socket, auth, header, payload, false).await?;
        }
        Ok(())
    }

    async fn dispatch(
        &self,
        auth: &mut WsAuthenticationContext,
        peer: &str,
        session_id: u64,
        pending: &mut PendingRequests,
        header: WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> Result<Option<(WsEnvelopeHeader, Vec<u8>)>> {
        if !auth.verify(&header, &payload) {
            return Err(WsError::Policy("invalid WebSocket message authentication"));
        }
        Ok(self
            .dispatch_verified(auth, peer, session_id, pending, header, payload)
            .await)
    }

    async fn dispatch_verified(
        &self,
        auth: &WsAuthenticationContext,
        peer: &str,
        session_id: u64,
        pending: &mut PendingRequests,
        header: WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> Option<(WsEnvelopeHeader, Vec<u8>)> {
        if is_control_or_response(&header.kind) {
            self.dispatch_control_or_response(peer, session_id, pending, header, payload)
        } else {
            self.handle_business_message(&auth.shared_processor(), peer, header, payload)
                .await
        }
    }

    fn dispatch_control_or_response(
        &self,
        peer: &str,
        session_id: u64,
        pending: &mut PendingRequests,
        header: WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> Option<(WsEnvelopeHeader, Vec<u8>)> {
        match header.kind.as_str() {
            message_type::HEARTBEAT => {
                let mut ack = WsEnvelopeHeader::new(message_type::HEARTBEAT_ACK);
                ack.request_id = header.request_id;
                return Some((ack, Vec::new()));
            }
            message_type::NOTIFY_EXIT => {
                tracing::info!(peer, session_id, "WS notify exit");
                self.sessions.notice(PeerNotice::Exit {
                    peer: peer.to_owned(),
                    session_id,
                });
            }
            message_type::NOTIFY_REMOVE => {
                tracing::info!(peer, "WS notify remove");
                self.sessions.notice(PeerNotice::Remove(peer.to_owned()));
            }
            message_type::HEARTBEAT_ACK
            | message_type::PASTE_PUSH_ACK
            | message_type::FILE_PULL_RESPONSE
            | message_type::ERROR => pending.complete(header, payload),
            _ => {}
        }
        None
    }

    async fn handle_business_message(
        &self,
        processor: &Arc<SecureMessageProcessor>,
        peer: &str,
        header: WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> Option<(WsEnvelopeHeader, Vec<u8>)> {
        match header.kind.as_str() {
            message_type::FILE_PULL_REQUEST => {
                // Kotlin serves these to an extension it pushed files to; Rust does not
                // push files to extensions yet. Answer, so the requester need not time out.
                tracing::debug!(peer, "Unsupported WebSocket file pull request");
                let request_id = header.request_id?;
                let mut reply = WsEnvelopeHeader::new(message_type::ERROR);
                reply.request_id = Some(request_id);
                return Some((reply, b"File pull is not supported".to_vec()));
            }
            message_type::PASTE_PUSH => {
                let result = self.receive_paste(processor, peer, &header, payload).await;
                if let Some(request_id) = header.request_id {
                    let (kind, payload) = match result {
                        Ok(()) => (message_type::PASTE_PUSH_ACK, Vec::new()),
                        Err(code) => (message_type::ERROR, code.name().as_bytes().to_vec()),
                    };
                    let mut reply = WsEnvelopeHeader::new(kind);
                    reply.request_id = Some(request_id);
                    return Some((reply, payload));
                } else if let Err(code) = result {
                    tracing::warn!(
                        peer,
                        error = code.name(),
                        "Uncorrelated WebSocket paste rejected"
                    );
                }
            }
            kind => tracing::warn!(peer, kind, "Unsupported WebSocket message"),
        }
        None
    }

    async fn receive_paste(
        &self,
        processor: &Arc<SecureMessageProcessor>,
        peer: &str,
        header: &WsEnvelopeHeader,
        payload: Vec<u8>,
    ) -> std::result::Result<(), Code> {
        if self.paste_sync.is_none() && self.file_pull.is_none() {
            return Err(Code::NOT_FOUND_API);
        }
        let paste = tokio::task::spawn_blocking({
            let encrypted = header.encrypted;
            let processor = processor.clone();
            move || {
                let payload = if encrypted {
                    processor
                        .decrypt(&payload)
                        .map_err(|_| Code::DECRYPT_FAIL)?
                } else {
                    payload
                };
                serde_json::from_slice::<PasteData>(&payload).map_err(|_| Code::SYNC_PASTE_ERROR)
            }
        })
        .await
        .map_err(|_| Code::SYNC_PASTE_ERROR)??;
        let seen: Vec<String> = header
            .relay_seen
            .iter()
            .flatten()
            .map(|id| id.trim())
            .filter(|id| !id.is_empty())
            .take(256)
            .map(str::to_owned)
            .collect();
        if paste.is_file_type() {
            // Kotlin `releaseRemotePasteData` claims the receive and schedules the pull, then
            // acknowledges; the files follow over this session.
            let file_pull = self
                .file_pull
                .as_ref()
                .ok_or(Code::SYNC_PASTE_NOT_FOUND_RESOURCE)?;
            return file_pull
                .receive_live_file_paste(peer.to_owned(), paste, seen)
                .await;
        }
        let sync = self.paste_sync.as_ref().ok_or(Code::NOT_FOUND_API)?;
        sync.receive_live_paste(peer.to_owned(), paste, seen).await
    }

    async fn authenticate_client(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
    ) -> Result<(String, SessionCapabilities)> {
        let challenge = WsAuthChallenge {
            session_id: STANDARD.encode(random_bytes(16)),
            nonce: random_bytes(32),
            pairing_version: self.app.pairing_version,
            capabilities: self.capabilities(),
        };
        self.answer_client_proof(socket, peer, processor, challenge)
            .await
    }

    async fn answer_client_proof(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
        challenge: WsAuthChallenge,
    ) -> Result<(String, SessionCapabilities)> {
        let local = &self.app.app_instance_id;
        write_auth(socket, message_type::AUTH_CHALLENGE, &challenge).await?;
        let proof: WsAuthProof = read_auth(socket, message_type::AUTH_PROOF).await?;
        let input = handshake_payload(CLIENT_PROOF, peer, local, &challenge);
        if !processor.verify_authentication(&input, &proof.authentication_code) {
            return Err(WsError::Policy("invalid WebSocket client proof"));
        }
        let input = handshake_payload(SERVER_PROOF, local, peer, &challenge);
        let ack = WsAuthProof {
            authentication_code: processor.authentication_code(&input).to_vec(),
            pairing_version: None,
            capabilities: Vec::new(),
        };
        write_auth(socket, message_type::AUTH_ACK, &ack).await?;
        Ok((
            challenge.session_id,
            SessionCapabilities::new(proof.pairing_version, &proof.capabilities),
        ))
    }

    async fn authenticate_server(
        &self,
        socket: &mut impl Socket,
        peer: &str,
        processor: &SecureMessageProcessor,
    ) -> Result<(String, SessionCapabilities)> {
        let local = &self.app.app_instance_id;
        let challenge: WsAuthChallenge = read_auth(socket, message_type::AUTH_CHALLENGE).await?;
        let input = handshake_payload(CLIENT_PROOF, local, peer, &challenge);
        let proof = WsAuthProof {
            authentication_code: processor.authentication_code(&input).to_vec(),
            pairing_version: self.app.pairing_version,
            capabilities: self.capabilities(),
        };
        write_auth(socket, message_type::AUTH_PROOF, &proof).await?;
        let ack: WsAuthProof = read_auth(socket, message_type::AUTH_ACK).await?;
        let input = handshake_payload(SERVER_PROOF, peer, local, &challenge);
        if !processor.verify_authentication(&input, &ack.authentication_code) {
            return Err(WsError::Policy("invalid WebSocket server proof"));
        }
        Ok((
            challenge.session_id,
            SessionCapabilities::new(challenge.pairing_version, &challenge.capabilities),
        ))
    }
}

fn platform_weight(platform: &Platform) -> u8 {
    if platform.is_extension() {
        2
    } else {
        u8::from(!platform.is_desktop())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WsQuery {
    app_instance_id: Option<String>,
    target_app_instance_id: Option<String>,
    auth_version: Option<String>,
}

pub fn ws_routing(connector: WsClientConnector) -> Router {
    Router::new()
        .route(PATH, get(upgrade))
        .with_state(connector)
}

async fn upgrade(
    State(connector): State<WsClientConnector>,
    Query(query): Query<WsQuery>,
    extensions: axum::http::Extensions,
    upgrade: WebSocketUpgrade,
) -> Response {
    let is_tls = extensions
        .get::<TransportContext>()
        .is_some_and(TransportContext::is_tls);
    if let Some(TransportContext::Tls {
        authenticated_peer, ..
    }) = extensions.get::<TransportContext>()
        && (authenticated_peer.is_none()
            || authenticated_peer.as_deref() != query.app_instance_id.as_deref())
    {
        return crate::net::response::fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    upgrade
        .max_frame_size(FRAME_LIMIT)
        .max_message_size(FRAME_LIMIT)
        .on_upgrade(move |mut socket| async move {
            if connector.sessions.is_paused() {
                tracing::info!(
                    peer = query.app_instance_id.as_deref().unwrap_or("<unknown>"),
                    "WS connection rejected while session manager paused"
                );
                close(&mut socket, close_code::AWAY, "Session manager paused").await;
                return;
            }
            let accepted = query.app_instance_id.and_then(|peer| {
                if query.target_app_instance_id.as_deref() != Some(&connector.app.app_instance_id)
                    || is_same_app_instance_id(&connector.app.app_instance_id, &peer)
                    || query.auth_version.as_deref() != Some(VERSION)
                {
                    return None;
                }
                let processor = connector.secure_store.get_message_processor(&peer).ok()?;
                let (connection, stopped) = connector.sessions.reserve(peer.clone(), false)?;
                Some((peer, processor, connection, stopped))
            });
            let Some((peer, processor, connection, stopped)) = accepted else {
                let (code, reason) = if connector.sessions.is_paused() {
                    (close_code::AWAY, "Session manager paused")
                } else {
                    (close_code::POLICY, "Paired peer authentication required")
                };
                close(&mut socket, code, reason).await;
                return;
            };
            connector
                .run(
                    socket,
                    is_tls,
                    &peer,
                    processor,
                    connection,
                    stopped,
                    Role::Acceptor,
                )
                .await;
        })
        .into_response()
}

async fn read_auth<T: serde::de::DeserializeOwned>(
    socket: &mut impl Socket,
    kind: &str,
) -> Result<T> {
    let Some((header, payload)) = read_envelope(socket, 1).await? else {
        return Err(WsError::Policy("WebSocket closed during authentication"));
    };
    if header.kind != kind || header.encrypted || header.payload_chunk_count != 1 {
        return Err(WsError::Policy(
            "unexpected WebSocket authentication message",
        ));
    }
    Ok(serde_json::from_slice(&payload)?)
}

async fn write_auth(
    socket: &mut impl Socket,
    kind: &str,
    body: &impl serde::Serialize,
) -> Result<()> {
    write_envelope(
        socket,
        WsEnvelopeHeader::new(kind),
        serde_json::to_vec(body)?,
        false,
    )
    .await
}

async fn send_heartbeat(
    socket: &mut impl Socket,
    auth: &mut WsAuthenticationContext,
    kind: &str,
) -> Result<()> {
    send_envelope(socket, auth, WsEnvelopeHeader::new(kind), Vec::new(), false).await
}

async fn send_envelope(
    socket: &mut impl Socket,
    auth: &mut WsAuthenticationContext,
    mut header: WsEnvelopeHeader,
    payload: Vec<u8>,
    chunks: bool,
) -> Result<()> {
    if !auth.sign(&mut header, &payload) {
        return Err(WsError::Policy("WebSocket sequence exhausted"));
    }
    write_envelope(socket, header, payload, chunks).await
}

async fn close(socket: &mut impl Socket, code: u16, reason: &'static str) {
    let _ = timeout(
        CLOSE_TIMEOUT,
        socket.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}

async fn finish_connection(socket: &mut impl Socket, peer: &str, result: Result<()>) {
    let (code, reason) = match result {
        Ok(()) => (close_code::NORMAL, "Connection closed"),
        Err(error) => {
            if matches!(error, WsError::Policy(_)) {
                tracing::warn!(%peer, %error, "WebSocket authentication rejected");
            } else {
                tracing::debug!(%peer, %error, "WebSocket closed with an error");
            }
            match error {
                WsError::Policy(_) | WsError::Timeout => {
                    (close_code::POLICY, "Authentication or heartbeat failed")
                }
                WsError::TryAgainLater(reason) => (CLOSE_CODE_TRY_AGAIN_LATER, reason),
                WsError::TooLarge => (close_code::SIZE, "Size limit exceeded"),
                WsError::KeepAliveTimeout => (close_code::AWAY, "Transport keepalive timed out"),
                _ => (close_code::PROTOCOL, "Invalid WebSocket message"),
            }
        }
    };
    close(socket, code, reason).await;
}

fn enqueue_response(
    responses: &mut VecDeque<(WsEnvelopeHeader, Vec<u8>)>,
    peer: &str,
    response: (WsEnvelopeHeader, Vec<u8>),
) {
    if responses.len() >= OUTGOING_CAPACITY {
        // The sender can retry after a missing reply. Keep the session
        // and its in-flight paste intact.
        responses.pop_front();
        tracing::debug!(peer, "Dropped oldest queued WebSocket response");
    }
    responses.push_back(response);
}

fn queue_business_message(
    peer: &str,
    budget: &Arc<InboundQueueBudget>,
    limits: &InboundQueueLimits,
    work_tx: &mpsc::UnboundedSender<(WsEnvelopeHeader, Vec<u8>)>,
    header: WsEnvelopeHeader,
    payload: Vec<u8>,
) -> Result<()> {
    let payload_bytes = payload.len();
    if !budget.try_reserve(payload_bytes) {
        tracing::warn!(
            peer,
            incoming_bytes = payload_bytes,
            max_bytes = limits.max_bytes,
            max_messages = limits.max_messages,
            "WS inbound business queue budget exceeded; closing session"
        );
        return Err(WsError::TryAgainLater(
            "Inbound business queue budget exceeded",
        ));
    }
    if work_tx.send((header, payload)).is_err() {
        budget.release(payload_bytes);
        return Err(WsError::Policy("WebSocket business worker closed"));
    }
    Ok(())
}
