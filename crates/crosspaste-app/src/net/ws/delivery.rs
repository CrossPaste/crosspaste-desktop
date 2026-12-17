//! WebSocket sends wait for their reply on the session that sent them: a paste for its
//! acknowledgement, a request for its response.

use std::collections::HashMap;
use std::time::Duration;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::net::ws::{WsEnvelopeHeader, capability, message_type};
use crosspaste_core::paste::PasteData;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::app_info_factory::PAIRING_VERSION;
use crate::net::client_api::{ClientApiError, ClientApiResult};

use super::frames::{EnvelopeWriter, PayloadMode, Socket};
use super::session_manager::Session;
use super::{WsSessionManager, authentication::WsAuthenticationContext};

const ACK_TIMEOUT: Duration = Duration::from_secs(30);
const HEARTBEAT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const OUTGOING_CAPACITY: usize = 8;

/// Error message returned by [`WsSessionManager::send_paste`] when a serialized paste exceeds
/// the peer's WebSocket payload limit (so callers can fall back to HTTP).
pub(crate) const WS_PAYLOAD_LIMIT_ERROR: &str = "Paste exceeds the peer's WebSocket payload limit";

/// Kotlin `WsMessageHandler.PASTE_INGESTION_FAILED_ERROR` (temporary receiver persistence/processing failure).
pub(crate) const WS_PASTE_INGESTION_FAILED_ERROR: &str = "Paste ingestion failed";

/// Kotlin `WsMessageHandler.NO_SYNC_HANDLER_ERROR` (fresh-pairing race before sync handler registration).
pub(crate) const WS_NO_SYNC_HANDLER_ERROR: &str = "No sync handler";

pub(crate) fn is_ws_payload_too_large(error: &ClientApiError) -> bool {
    matches!(
        error,
        ClientApiError::Failure(fail)
            if fail.error_code == Code::SYNC_PASTE_ERROR.code()
                && fail.message == WS_PAYLOAD_LIMIT_ERROR
    )
}

pub(crate) fn is_temporary_ws_paste_error(detail: &str) -> bool {
    detail.eq_ignore_ascii_case(WS_PASTE_INGESTION_FAILED_ERROR)
        || detail.eq_ignore_ascii_case(WS_NO_SYNC_HANDLER_ERROR)
        || detail.eq_ignore_ascii_case(Code::SYNC_PASTE_ERROR.name())
}

#[derive(Clone, Copy, Default)]
pub(super) struct SessionCapabilities {
    pub(super) chunks: bool,
    paste_ack: bool,
    pub(super) heartbeat_ack: bool,
}

impl SessionCapabilities {
    pub(super) fn new(pairing_version: Option<i32>, capabilities: &[String]) -> Self {
        Self {
            chunks: pairing_version.is_some_and(|version| version >= PAIRING_VERSION),
            paste_ack: capabilities
                .iter()
                .any(|capability| capability == capability::PASTE_PUSH_ACK),
            heartbeat_ack: capabilities
                .iter()
                .any(|capability| capability == capability::HEARTBEAT_ACK),
        }
    }
}

pub(super) struct OutgoingPaste {
    pub(super) header: WsEnvelopeHeader,
    pub(super) payload: Vec<u8>,
    pub(super) mode: PayloadMode,
    /// The message type that completes a correlated send. Any other reply fails it.
    pub(super) reply: &'static str,
    /// The reply's payload, or empty once an uncorrelated message is written.
    pub(super) response: oneshot::Sender<ClientApiResult<Vec<u8>>>,
}

impl WsSessionManager {
    pub async fn send_paste(
        &self,
        peer: &str,
        paste: &PasteData,
        seen: Vec<String>,
        encrypt: bool,
        is_extension: bool,
    ) -> ClientApiResult<()> {
        self.send_paste_with_timeout(peer, paste, seen, encrypt, is_extension, ACK_TIMEOUT)
            .await
    }

    pub(super) async fn send_paste_with_timeout(
        &self,
        peer: &str,
        paste: &PasteData,
        seen: Vec<String>,
        encrypt: bool,
        is_extension: bool,
        deadline: Duration,
    ) -> ClientApiResult<()> {
        let unavailable = || ClientApiError::ConnectionRefused;
        let session = self.session(peer).ok_or_else(unavailable)?;
        // TLS (`wss://`) already provides transport confidentiality; disable frame-level AES-CBC.
        let effective_encrypt = encrypt && !session.is_tls;
        let mut header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
        header.encrypted = effective_encrypt;
        header.relay_seen = (!seen.is_empty()).then_some(seen);
        if session.capabilities.paste_ack {
            header.request_id = Some(uuid::Uuid::new_v4().to_string());
        }
        let mode = if session.capabilities.chunks {
            PayloadMode::Chunked
        } else if is_extension {
            // The browser supports large outgoing frames from us without negotiating chunks.
            // Tungstenite's frame and message limits apply only to incoming frames.
            PayloadMode::ExtensionSingleFrame
        } else {
            PayloadMode::SingleFrame
        };
        let (response, received) = oneshot::channel();
        timeout(deadline, async {
            // Acquire a bounded queue slot before allocating the serialized paste.
            let slot = session
                .outgoing
                .reserve()
                .await
                .map_err(|_| unavailable())?;
            let payload = serde_json::to_vec(paste).map_err(|_| ClientApiError::UnknownError)?;
            // AES-CBC prepends a 16-byte IV and pads to the next complete block.
            let wire_size = if effective_encrypt {
                (payload.len() / 16 + 2) * 16
            } else {
                payload.len()
            };
            if wire_size > mode.limit() {
                return Err(ClientApiError::with_code(
                    Code::SYNC_PASTE_ERROR,
                    WS_PAYLOAD_LIMIT_ERROR,
                ));
            }
            slot.send(OutgoingPaste {
                header,
                payload,
                mode,
                reply: message_type::PASTE_PUSH_ACK,
                response,
            });
            received.await.map_err(|_| unavailable())?.map(drop)
        })
        .await
        .map_err(|_| ClientApiError::RequestTimeout)?
    }

    /// Checks whether an active authenticated WebSocket session exists for `peer` and, when
    /// the peer advertises `heartbeat_ack`, verifies liveness with a correlated `HEARTBEAT` probe.
    /// A dead probed session is closed without disturbing any newer concurrent session.
    pub async fn is_session_alive(&self, peer: &str) -> bool {
        self.is_session_alive_with_timeout(peer, HEARTBEAT_PROBE_TIMEOUT)
            .await
    }

    pub(crate) async fn is_session_alive_with_timeout(
        &self,
        peer: &str,
        deadline: Duration,
    ) -> bool {
        let Some(session) = self.session(peer) else {
            return false;
        };
        if !session.capabilities.heartbeat_ack {
            return true;
        }
        let activity_before = session.activity.snapshot();
        match self
            .send_session_request(
                &session,
                message_type::HEARTBEAT,
                Vec::new(),
                message_type::HEARTBEAT_ACK,
                deadline,
            )
            .await
        {
            Ok(_) => true,
            Err(ClientApiError::RequestTimeout) => {
                if self.current_session_id(peer) == Some(session.id)
                    && session.activity.snapshot() != activity_before
                {
                    tracing::debug!(
                        peer,
                        session_id = session.id,
                        "WebSocket heartbeat probe timed out while session showed active traffic; keeping session"
                    );
                    return true;
                }
                self.close_session_if_id(peer, session.id);
                false
            }
            Err(_) => {
                self.close_session_if_id(peer, session.id);
                false
            }
        }
    }

    /// Kotlin `wsSessionManager.request`: a correlated message whose answer is a `reply`
    /// message, returned as its payload. An `error` answer fails with the peer's detail.
    pub(crate) async fn request(
        &self,
        peer: &str,
        kind: &str,
        payload: Vec<u8>,
        reply: &'static str,
        deadline: Duration,
    ) -> ClientApiResult<Vec<u8>> {
        let session = self
            .session(peer)
            .ok_or(ClientApiError::ConnectionRefused)?;
        self.send_session_request(&session, kind, payload, reply, deadline)
            .await
    }

    async fn send_session_request(
        &self,
        session: &Session,
        kind: &str,
        payload: Vec<u8>,
        reply: &'static str,
        deadline: Duration,
    ) -> ClientApiResult<Vec<u8>> {
        let unavailable = || ClientApiError::ConnectionRefused;
        let mut header = WsEnvelopeHeader::new(kind);
        header.request_id = Some(uuid::Uuid::new_v4().to_string());
        let (response, received) = oneshot::channel();
        timeout(deadline, async {
            let slot = session
                .outgoing
                .reserve()
                .await
                .map_err(|_| unavailable())?;
            slot.send(OutgoingPaste {
                header,
                payload,
                mode: PayloadMode::SingleFrame,
                reply,
                response,
            });
            received.await.map_err(|_| unavailable())?
        })
        .await
        .map_err(|_| ClientApiError::RequestTimeout)?
    }
}

impl WsSessionManager {
    /// Kotlin `wsSessionManager.send(peer, WsEnvelope(type = kind))` for an empty control
    /// message such as `notify_exit`. True once the message was written to the peer's
    /// current session; false when there is none or it did not go out within `deadline`.
    pub async fn send_control(&self, peer: &str, kind: &str, deadline: Duration) -> bool {
        let Some(session) = self.session(peer) else {
            return false;
        };
        let (response, received) = oneshot::channel();
        let sent = timeout(deadline, async {
            let slot = session.outgoing.reserve().await.ok()?;
            slot.send(OutgoingPaste {
                header: WsEnvelopeHeader::new(kind),
                payload: Vec::new(),
                mode: PayloadMode::SingleFrame,
                reply: "",
                response,
            });
            received.await.ok()
        })
        .await;
        matches!(sent, Ok(Some(Ok(_))))
    }
}

type Reply = oneshot::Sender<ClientApiResult<Vec<u8>>>;

#[derive(Default)]
pub(super) struct PendingRequests(HashMap<String, (&'static str, Reply)>);

impl PendingRequests {
    pub(super) async fn prepare(
        &mut self,
        auth: &mut WsAuthenticationContext,
        mut command: OutgoingPaste,
    ) -> super::Result<Option<SendingPaste>> {
        if command.response.is_closed() {
            return Ok(None);
        }
        self.0.retain(|_, (_, response)| !response.is_closed());
        // Only correlated sends wait here; an uncorrelated notice completes once written.
        if command.header.request_id.is_some() && self.0.len() >= OUTGOING_CAPACITY {
            let _ = command.response.send(Err(ClientApiError::with_code(
                Code::SYNC_PASTE_ERROR,
                "Too many pending WebSocket deliveries",
            )));
            return Ok(None);
        }
        if command.header.encrypted {
            let processor = auth.shared_processor();
            command.payload =
                tokio::task::spawn_blocking(move || processor.encrypt(&command.payload))
                    .await
                    .map_err(|_| super::WsError::Policy("WebSocket encryption failed"))?;
        }
        let request_id = command.header.request_id.clone();
        if !auth.sign(&mut command.header, &command.payload) {
            return Err(super::WsError::Policy("WebSocket sequence exhausted"));
        }
        let is_data_transfer = command.header.kind != message_type::HEARTBEAT;
        let writer = EnvelopeWriter::new(command.header, command.payload, command.mode)?;
        // Track before writing the last frame. A full-duplex peer can answer as soon
        // as the transport accepts it.
        let response = if let Some(id) = request_id {
            self.0.insert(id, (command.reply, command.response));
            None
        } else {
            Some(command.response)
        };
        Ok(Some(SendingPaste {
            writer,
            response,
            is_data_transfer,
        }))
    }

    pub(super) fn sent(&mut self, batch: SendingPaste) {
        if let Some(response) = batch.response {
            let _ = response.send(Ok(Vec::new()));
        }
    }

    pub(super) fn complete(&mut self, header: WsEnvelopeHeader, payload: Vec<u8>) {
        if let Some((reply, response)) = header.request_id.and_then(|id| self.0.remove(&id)) {
            let result = if header.kind == reply {
                Ok(payload)
            } else {
                let detail = String::from_utf8_lossy(&payload);
                let code = if reply == message_type::PASTE_PUSH_ACK
                    && is_temporary_ws_paste_error(&detail)
                {
                    Code::SYNC_PASTE_ERROR
                } else {
                    Code::SYNC_PASTE_REJECTED_BY_PEER
                };
                Err(ClientApiError::with_code(code, detail.into_owned()))
            };
            let _ = response.send(result);
        }
    }
}

pub(super) struct SendingPaste {
    writer: EnvelopeWriter,
    response: Option<Reply>,
    is_data_transfer: bool,
}

impl SendingPaste {
    pub(super) fn is_data_transfer(&self) -> bool {
        self.is_data_transfer
    }

    pub(super) async fn send_next(&mut self, socket: &mut impl Socket) -> super::Result<bool> {
        self.writer.send_next(socket).await
    }
}
