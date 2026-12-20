//! The Kotlin wire envelope is a JSON text message followed by zero or more binary messages.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use crosspaste_core::net::ws::{
    WS_MAX_FRAME_SIZE, WS_MAX_PAYLOAD_SIZE, WS_PAYLOAD_CHUNK_SIZE, WsEnvelopeHeader,
};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::{self, protocol::CloseFrame as TungsteniteClose};

use super::{Result, WsError};

pub(super) const FRAME_LIMIT: usize = WS_MAX_FRAME_SIZE as usize;

/// Underlying client stream supporting both legacy plaintext `ws://` and Protocol v4 `wss://`
/// (TLS 1.3 mTLS with SPKI pinning).
pub(super) enum ClientStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for ClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

pub(super) type ClientSocket = tokio_tungstenite::WebSocketStream<ClientStream>;

/// Both transports use tungstenite, but axum exposes its own message types.
pub(super) trait Socket: Send {
    fn receive(&mut self) -> impl Future<Output = Result<Option<Message>>> + Send;
    fn send(&mut self, message: Message) -> impl Future<Output = Result<()>> + Send;
}

impl Socket for WebSocket {
    async fn receive(&mut self) -> Result<Option<Message>> {
        self.recv().await.transpose().map_err(|error| {
            match error.into_inner().downcast::<tungstenite::Error>() {
                Ok(error) => transport_error(*error),
                Err(error) => WsError::Transport(error),
            }
        })
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        self.send(message)
            .await
            .map_err(|error| WsError::Transport(error.into_inner()))
    }
}

impl<S> Socket for tokio_tungstenite::WebSocketStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    async fn receive(&mut self) -> Result<Option<Message>> {
        use tungstenite::Message as Wire;
        while let Some(message) = self.next().await {
            let message = match message.map_err(transport_error)? {
                Wire::Text(text) => Message::Text(text.as_str().into()),
                Wire::Binary(bytes) => Message::Binary(bytes),
                Wire::Ping(bytes) => Message::Ping(bytes),
                Wire::Pong(bytes) => Message::Pong(bytes),
                Wire::Close(close) => Message::Close(close.map(|frame| CloseFrame {
                    code: frame.code.into(),
                    reason: frame.reason.as_str().into(),
                })),
                Wire::Frame(_) => continue,
            };
            return Ok(Some(message));
        }
        Ok(None)
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        use tungstenite::Message as Wire;
        let message = match message {
            Message::Text(text) => Wire::Text(text.as_str().into()),
            Message::Binary(bytes) => Wire::Binary(bytes),
            Message::Ping(bytes) => Wire::Ping(bytes),
            Message::Pong(bytes) => Wire::Pong(bytes),
            Message::Close(close) => Wire::Close(close.map(|frame| TungsteniteClose {
                code: frame.code.into(),
                reason: frame.reason.as_str().into(),
            })),
        };
        SinkExt::send(self, message).await.map_err(transport_error)
    }
}

fn transport_error(error: tungstenite::Error) -> WsError {
    match error {
        tungstenite::Error::Capacity(_) => WsError::TooLarge,
        error => WsError::Transport(Box::new(error)),
    }
}

pub(super) const PING_INTERVAL: Duration = Duration::from_secs(30);
pub(super) const PONG_TIMEOUT: Duration = Duration::from_secs(10);

/// Drive transport ping/pong between frames, including while reading a chunked
/// envelope. Browsers answer at the protocol layer without invoking application code.
pub(super) struct KeepAlive<'a, S> {
    socket: &'a mut S,
    deadline: Instant,
    ping: Option<Bytes>,
}

impl<'a, S: Socket> KeepAlive<'a, S> {
    pub(super) fn new(socket: &'a mut S) -> Self {
        Self {
            socket,
            deadline: Instant::now() + PING_INTERVAL,
            ping: None,
        }
    }
}

pub(super) enum KeepAliveEvent {
    Tick,
    Pong,
    Message(Option<Message>),
}

impl<S: Socket> KeepAlive<'_, S> {
    // Cancel-safe while waiting alongside the outgoing queue.
    pub(super) async fn next(&mut self) -> Result<KeepAliveEvent> {
        loop {
            let message = tokio::select! {
                biased;
                _ = sleep_until(self.deadline) => return Ok(KeepAliveEvent::Tick),
                message = self.socket.receive() => message?,
            };
            if let Some(Message::Pong(pong)) = message {
                if self.ping.as_ref() == Some(&pong) {
                    self.ping = None;
                    self.deadline = Instant::now() + PING_INTERVAL;
                    return Ok(KeepAliveEvent::Pong);
                }
            } else {
                return Ok(KeepAliveEvent::Message(message));
            }
        }
    }

    pub(super) async fn probe(&mut self) -> Result<()> {
        if self.ping.is_some() {
            return Err(WsError::KeepAliveTimeout);
        }
        let ping = Bytes::from(crosspaste_crypto::random_bytes(8));
        self.send(Message::Ping(ping.clone())).await?;
        self.deadline = Instant::now() + PONG_TIMEOUT;
        self.ping = Some(ping);
        Ok(())
    }

    /// Sends an immediate keepalive ping unless one is already awaiting its pong
    /// (used after system wake so half-open sockets fail promptly instead of waiting
    /// for the 30 s idle ping interval).
    pub(super) async fn probe_now(&mut self) -> Result<()> {
        if self.ping.is_some() {
            return Ok(());
        }
        self.probe().await
    }
}

impl<S: Socket> Socket for KeepAlive<'_, S> {
    async fn receive(&mut self) -> Result<Option<Message>> {
        loop {
            match self.next().await? {
                KeepAliveEvent::Message(message) => return Ok(message),
                KeepAliveEvent::Tick => self.probe().await?,
                KeepAliveEvent::Pong => {}
            }
        }
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        timeout(PONG_TIMEOUT, self.socket.send(message))
            .await
            .map_err(|_| WsError::KeepAliveTimeout)?
    }
}

#[derive(Default)]
pub(super) struct EnvelopeReader {
    pending: Option<(WsEnvelopeHeader, Vec<u8>, i32)>,
}

impl EnvelopeReader {
    pub(super) fn push(
        &mut self,
        frame: Message,
        max_chunks: i32,
    ) -> Result<Option<(WsEnvelopeHeader, Vec<u8>)>> {
        if matches!(frame, Message::Ping(_) | Message::Pong(_)) {
            return Ok(None);
        }
        if let Some((_, payload, remaining)) = &mut self.pending {
            let Message::Binary(bytes) = frame else {
                return Err(WsError::Malformed("expected a WebSocket binary chunk"));
            };
            if bytes.len() > FRAME_LIMIT
                || bytes.len() > WS_MAX_PAYLOAD_SIZE as usize - payload.len()
            {
                return Err(WsError::TooLarge);
            }
            payload.extend_from_slice(&bytes);
            *remaining -= 1;
            return Ok(if *remaining == 0 {
                self.pending
                    .take()
                    .map(|(header, payload, _)| (header, payload))
            } else {
                None
            });
        }
        let Message::Text(text) = frame else {
            return Err(WsError::Malformed("expected a WebSocket text header"));
        };
        let header: WsEnvelopeHeader = serde_json::from_str(text.as_str())?;
        if !(1..=max_chunks).contains(&header.payload_chunk_count)
            || (!header.has_payload && header.payload_chunk_count != 1)
        {
            return Err(WsError::Malformed("invalid WebSocket chunk count"));
        }
        if !header.has_payload {
            return Ok(Some((header, Vec::new())));
        }
        let count = header.payload_chunk_count;
        self.pending = Some((header, Vec::new(), count));
        Ok(None)
    }

    pub(super) fn finish(&self) -> Result<()> {
        if self.pending.is_some() {
            return Err(WsError::Malformed("expected a WebSocket binary chunk"));
        }
        Ok(())
    }
}

pub(super) async fn read_envelope(
    socket: &mut impl Socket,
    max_chunks: i32,
) -> Result<Option<(WsEnvelopeHeader, Vec<u8>)>> {
    let mut reader = EnvelopeReader::default();
    while let Some(frame) = socket.receive().await? {
        if matches!(frame, Message::Close(_)) {
            break;
        }
        if let Some(envelope) = reader.push(frame, max_chunks)? {
            return Ok(Some(envelope));
        }
    }
    reader.finish()?;
    Ok(None)
}

pub(super) struct EnvelopeWriter {
    header: Option<Message>,
    payload: Bytes,
    chunk_size: usize,
}

#[derive(Clone, Copy)]
pub(super) enum PayloadMode {
    SingleFrame,
    Chunked,
    ExtensionSingleFrame,
}

impl PayloadMode {
    pub(super) fn limit(self) -> usize {
        match self {
            Self::SingleFrame => FRAME_LIMIT,
            Self::Chunked | Self::ExtensionSingleFrame => WS_MAX_PAYLOAD_SIZE as usize,
        }
    }

    fn chunk_size(self) -> usize {
        match self {
            Self::Chunked => WS_PAYLOAD_CHUNK_SIZE as usize,
            _ => self.limit(),
        }
    }
}

impl EnvelopeWriter {
    pub(super) fn new(
        mut header: WsEnvelopeHeader,
        payload: Vec<u8>,
        mode: PayloadMode,
    ) -> Result<Self> {
        if payload.len() > mode.limit() {
            return Err(WsError::TooLarge);
        }
        let chunk_size = mode.chunk_size();
        header.has_payload = !payload.is_empty();
        header.payload_chunk_count = payload.len().div_ceil(chunk_size).max(1) as i32;
        let text = serde_json::to_string(&header)?;
        if text.len() > FRAME_LIMIT {
            return Err(WsError::TooLarge);
        }
        Ok(Self {
            header: Some(Message::Text(text.into())),
            payload: Bytes::from(payload),
            chunk_size,
        })
    }

    pub(super) async fn send_next(&mut self, socket: &mut impl Socket) -> Result<bool> {
        let frame = self.header.take().unwrap_or_else(|| {
            let count = self.payload.len().min(self.chunk_size);
            Message::Binary(self.payload.split_to(count))
        });
        socket.send(frame).await?;
        Ok(self.payload.is_empty())
    }
}

pub(super) async fn write_envelope(
    socket: &mut impl Socket,
    header: WsEnvelopeHeader,
    payload: Vec<u8>,
    peer_supports_chunks: bool,
) -> Result<()> {
    let mode = if peer_supports_chunks {
        PayloadMode::Chunked
    } else {
        PayloadMode::SingleFrame
    };
    let mut writer = EnvelopeWriter::new(header, payload, mode)?;
    while !writer.send_next(socket).await? {}
    Ok(())
}
