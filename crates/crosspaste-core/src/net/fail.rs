use serde::{Deserialize, Serialize};

/// Body of a non-200 HTTP response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailResponse {
    pub error_code: i32,
    #[serde(default)]
    pub message: String,
}
