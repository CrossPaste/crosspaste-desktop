//! Discovery record (`cli-endpoint.json` / `cli-endpoint.dev.json`) for the local CLI server.

use serde::{Deserialize, Serialize};

/// Discovery record written atomically by the running app once its CLI socket is ready and
/// deleted on shutdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliEndpoint {
    pub pid: i64,
    pub socket_path: String,
    pub api_version: i32,
    pub app_instance_id: String,
    /// Per-instance bearer secret required when serving over loopback TCP (Windows).
    /// Omitted on Unix domain sockets where filesystem permissions enforce user isolation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}
