use serde::{Deserialize, Serialize};

pub const FILE_PULL_PATH: &str = "/pull/file";
pub const ICON_PULL_PREFIX: &str = "/pull/icon/";
pub const ICON_PULL_PATH: &str = "/pull/icon/{source}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullFileRequest {
    pub id: i64,
    pub chunk_index: i32,
}

/// WebSocket file pull: chunk mode (desktop to desktop) or whole-file mode (browser
/// extension, looked up by `id` on desktop or by `hash` on the extension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum WsPullFileRequest {
    #[serde(rename = "chunk", rename_all = "camelCase")]
    Chunk { id: i64, chunk_index: i32 },
    #[serde(rename = "whole", rename_all = "camelCase")]
    Whole {
        #[serde(default)]
        id: i64,
        #[serde(default)]
        hash: String,
        file_name: String,
        #[serde(default)]
        relative_path: Option<String>,
    },
}
