//! A browser extension's end of a WebSocket session, for tests in and outside this module.

use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::codec;
use crosspaste_core::dto::pull::WsPullFileRequest;
use crosspaste_core::net::ws::{WS_MAX_PAYLOAD_CHUNK_COUNT, WsEnvelopeHeader, message_type};
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem, PasteType, create};
use tokio::time::timeout;

use super::authentication::WsAuthenticationContext;
use super::frames::{ClientSocket, ClientStream, read_envelope};
use super::{PATH, WsClientConnector, send_envelope, send_heartbeat};
use crate::sync::test_support::{Device, LOOPBACK};

const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct ExtensionSession {
    socket: ClientSocket,
    auth: WsAuthenticationContext,
}

impl ExtensionSession {
    /// Dials the desktop serving `/ws/sync` on `port` as `extension`, as the extension's
    /// client does, and authenticates with the first heartbeat.
    pub(crate) async fn connect(port: u16, extension: &Device, desktop: &str) -> Self {
        let query = format!(
            "appInstanceId={}&targetAppInstanceId={desktop}&authVersion=1",
            extension.id()
        );
        let tcp = tokio::net::TcpStream::connect((LOOPBACK, port))
            .await
            .unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async(
            format!("ws://{LOOPBACK}:{port}{PATH}?{query}"),
            ClientStream::Plain(tcp),
        )
        .await
        .unwrap();
        let client = WsClientConnector::new(
            extension.app_info.clone(),
            extension.secure_store.clone(),
            Arc::default(),
        );
        let processor = client.secure_store.get_message_processor(desktop).unwrap();
        let (session_id, _) = client
            .authenticate_server(&mut socket, desktop, &processor)
            .await
            .unwrap();
        let auth = WsAuthenticationContext::new(
            session_id,
            extension.id().into(),
            desktop.into(),
            processor,
        );
        let mut session = Self { socket, auth };
        session.heartbeat().await;
        session
    }

    pub(crate) async fn send(&mut self, header: WsEnvelopeHeader, payload: Vec<u8>) {
        send_envelope(&mut self.socket, &mut self.auth, header, payload, false)
            .await
            .unwrap();
    }

    /// A paste push as the extension sends it: in the clear, without a request ID.
    pub(crate) async fn push(&mut self, paste: &PasteData) {
        let header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
        self.send(header, serde_json::to_vec(paste).unwrap()).await;
    }

    /// The desktop's next message, which must be correctly authenticated.
    pub(crate) async fn next(&mut self) -> (WsEnvelopeHeader, Vec<u8>) {
        let (header, payload) = timeout(
            REPLY_TIMEOUT,
            read_envelope(&mut self.socket, WS_MAX_PAYLOAD_CHUNK_COUNT),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert!(self.auth.verify(&header, &payload));
        (header, payload)
    }

    /// Sends a heartbeat; the desktop's next message must be its answer.
    pub(crate) async fn heartbeat(&mut self) {
        send_heartbeat(&mut self.socket, &mut self.auth, message_type::HEARTBEAT)
            .await
            .unwrap();
        assert_eq!(self.next().await.0.kind, message_type::HEARTBEAT_ACK);
    }

    /// Reads the next raw tungstenite frame (including transport Ping/Pong control frames).
    pub(crate) async fn next_raw(
        &mut self,
    ) -> Option<
        Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
    > {
        use futures_util::StreamExt;
        self.socket.next().await
    }

    /// Reads the desktop's next message, which must be a file request, and answers it with
    /// `reply`'s message type and payload.
    pub(crate) async fn answer(
        &mut self,
        reply: impl FnOnce(&WsPullFileRequest) -> (&'static str, Vec<u8>),
    ) -> WsPullFileRequest {
        let (header, payload) = self.next().await;
        assert_eq!(header.kind, message_type::FILE_PULL_REQUEST);
        assert!(!header.encrypted);
        let request: WsPullFileRequest = serde_json::from_slice(&payload).unwrap();
        let (kind, bytes) = reply(&request);
        let mut response = WsEnvelopeHeader::new(kind);
        response.request_id = header.request_id;
        self.send(response, bytes).await;
        request
    }
}

/// A file paste as the extension's collector builds it: the files' sizes and hashes in the
/// tree, and an ID from the extension's clock.
pub(crate) fn extension_file_paste(extension: &str, files: &[(&str, &[u8])]) -> PasteData {
    let item = create::files(
        Vec::new(),
        None,
        files.iter().map(|(name, _)| (*name).into()).collect(),
        files
            .iter()
            .map(|(name, content)| {
                (
                    (*name).into(),
                    FileInfoTree::File {
                        size: content.len() as i64,
                        hash: codec::hash(content),
                    },
                )
            })
            .collect(),
        None,
    );
    PasteData {
        id: 1_763_366_400_000,
        app_instance_id: extension.into(),
        hash: item.hash.clone(),
        size: item.size,
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(item)),
        ..PasteData::default()
    }
}

/// Marks `extension` in `desktop`'s database as a connected browser extension.
pub(crate) fn know_extension(desktop: &Device, extension: &Device) {
    desktop.know(
        extension,
        0,
        Vec::new(),
        crosspaste_storage::sync::sync_state::CONNECTED,
        None,
    );
    desktop
        .database
        .connection()
        .execute(
            "UPDATE SyncRuntimeInfoEntity SET platformName = 'ChromeExtension' WHERE appInstanceId = ?",
            [extension.id()],
        )
        .unwrap();
}
