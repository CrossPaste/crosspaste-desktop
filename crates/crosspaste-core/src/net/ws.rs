use serde::{Deserialize, Serialize};

use crate::codec::{base64_bytes, base64_bytes_opt};

/// Max single WebSocket frame. A larger frame makes the receiver drop the whole
/// connection (1009), while the sender's write still succeeds.
pub const WS_MAX_FRAME_SIZE: i64 = 1024 * 1024;
/// Binary chunk size of a chunked payload; equal to the frame limit (the receive check is `>`).
pub const WS_PAYLOAD_CHUNK_SIZE: i32 = 1024 * 1024;
/// Max reassembled payload: 2x the largest configurable non-file paste.
pub const WS_MAX_PAYLOAD_SIZE: i64 = 128 * 1024 * 1024;
pub const WS_MAX_PAYLOAD_CHUNK_COUNT: i32 =
    (WS_MAX_PAYLOAD_SIZE / WS_PAYLOAD_CHUNK_SIZE as i64) as i32;

/// Text-frame header. With `has_payload`, the next `payload_chunk_count` Binary frames
/// concatenate to the payload. A count above 1 may only go to peers that advertised
/// pairing version >= 3; `payload_chunk_count` and `relay_seen` are outside the MAC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsEnvelopeHeader {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub encrypted: bool,
    #[serde(default)]
    pub has_payload: bool,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub auth_session_id: Option<String>,
    #[serde(default)]
    pub auth_sequence: Option<i64>,
    #[serde(default, with = "base64_bytes_opt")]
    pub authentication_code: Option<Vec<u8>>,
    #[serde(default = "one")]
    pub payload_chunk_count: i32,
    #[serde(default)]
    pub relay_seen: Option<Vec<String>>,
}

fn one() -> i32 {
    1
}

impl WsEnvelopeHeader {
    pub fn new(kind: impl Into<String>) -> Self {
        WsEnvelopeHeader {
            kind: kind.into(),
            encrypted: false,
            has_payload: false,
            request_id: None,
            auth_session_id: None,
            auth_sequence: None,
            authentication_code: None,
            payload_chunk_count: 1,
            relay_seen: None,
        }
    }
}

/// Handshake challenge (server to client). `pairing_version`/`capabilities` are not
/// covered by the handshake MAC: tampering can only downgrade optional behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsAuthChallenge {
    pub session_id: String,
    #[serde(with = "base64_bytes")]
    pub nonce: Vec<u8>,
    #[serde(default)]
    pub pairing_version: Option<i32>,
    /// A set on the Kotlin side; order is preserved on the wire.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsAuthProof {
    #[serde(with = "base64_bytes")]
    pub authentication_code: Vec<u8>,
    #[serde(default)]
    pub pairing_version: Option<i32>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Values of [`WsEnvelopeHeader::kind`].
pub mod message_type {
    pub const HEARTBEAT: &str = "heartbeat";
    pub const HEARTBEAT_ACK: &str = "heartbeat_ack";
    pub const PASTE_PUSH: &str = "paste_push";
    pub const PASTE_PUSH_ACK: &str = "paste_push_ack";
    pub const SYNC_INFO: &str = "sync_info";
    pub const NOTIFY_EXIT: &str = "notify_exit";
    pub const NOTIFY_REMOVE: &str = "notify_remove";
    pub const FILE_PULL_REQUEST: &str = "file_pull_request";
    pub const FILE_PULL_RESPONSE: &str = "file_pull_response";
    pub const PASTE_REJECTED_OVERSIZE: &str = "paste_rejected_oversize";
    pub const ERROR: &str = "error";
    pub const AUTH_CHALLENGE: &str = "auth_challenge";
    pub const AUTH_PROOF: &str = "auth_proof";
    pub const AUTH_ACK: &str = "auth_ack";
}

/// Optional transport behaviors advertised during the handshake.
pub mod capability {
    pub const PASTE_PUSH_ACK: &str = "paste_push_ack";
    pub const HEARTBEAT_ACK: &str = "heartbeat_ack";
    pub const SUPPORTED: &[&str] = &[PASTE_PUSH_ACK, HEARTBEAT_ACK];
}
