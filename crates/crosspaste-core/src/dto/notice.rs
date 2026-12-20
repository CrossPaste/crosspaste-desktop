use serde::{Deserialize, Serialize};

/// Sent to a receiver (typically the browser extension) when a paste was rejected for
/// exceeding the receiver's size limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OversizePasteNotice {
    pub reason: OversizeReason,
    /// Offending file; `None` for [`OversizeReason::TotalTooLarge`].
    #[serde(default)]
    pub file_name: Option<String>,
    pub actual_size: i64,
    pub size_limit_bytes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OversizeReason {
    FileTooLarge,
    TotalTooLarge,
}
