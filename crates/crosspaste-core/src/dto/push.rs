use serde::{Deserialize, Serialize};

/// The HTTP endpoint for uploading one file push chunk.
pub const FILE_PUSH_PATH: &str = "/sync/file/push";
pub const PUSH_COMPLETE_PATH: &str = "/sync/paste/push/complete";
pub const PUSH_PREPARE_PATH: &str = "/sync/paste";
pub const ICON_PUSH_PREFIX: &str = "/sync/icon/push/";
pub const ICON_PUSH_PATH: &str = "/sync/icon/push/{source}";

/// HTTP headers of the chunked push protocol (`PushHeaders`).
pub mod headers {
    pub const SYNC_MODE: &str = "X-Sync-Mode";
    pub const SYNC_MODE_PUSH: &str = "push";
    pub const PASTE_ID: &str = "X-Paste-Id";
    pub const CHUNK_INDEX: &str = "X-Chunk-Index";
    pub const SESSION_TOKEN: &str = "X-Session-Token";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPrepareResponse {
    pub paste_id: i64,
    pub chunk_count: i32,
    pub chunk_size: i64,
    pub session_token: String,
    /// The desktop knows the paste's `source` but has no icon for it; the sender should
    /// follow up with `POST /sync/icon/push/{source}`.
    #[serde(default)]
    pub need_icon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushCompleteResponse {
    pub missing_chunks: Vec<i32>,
}

impl PushCompleteResponse {
    pub fn is_complete(&self) -> bool {
        self.missing_chunks.is_empty()
    }
}
