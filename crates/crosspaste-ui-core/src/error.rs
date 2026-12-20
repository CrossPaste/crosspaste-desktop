use std::fmt;

use crosspaste_app::ServiceHostError;
use crosspaste_app::paste::paste_service::PasteServiceError;

/// Errors returned by the shared desktop presentation API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiError {
    /// Another CrossPaste instance (GUI or headless) already holds `app.lock`.
    AlreadyRunning { running_pid: Option<String> },
    /// Application host failed to start.
    StartupFailed(String),
    /// Operation attempted after the host has been shut down.
    HostStopped,
    /// SQLite / storage error while querying or updating history.
    Database(String),
    /// Requested paste row does not exist or has been deleted.
    PasteNotFound { paste_id: i64 },
    /// Requested tag row does not exist.
    TagNotFound { tag_id: i64 },
    /// Caller supplied an invalid argument (for example, a blank tag name).
    InvalidInput(String),
    /// No system clipboard adapter is available on this platform/session.
    PasteboardUnavailable,
    /// Writing the selected paste to the system clipboard failed.
    ClipboardWriteFailed(String),
    /// Sending a paste to a paired peer failed.
    SyncFailed(String),
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning {
                running_pid: Some(pid),
            } => write!(
                f,
                "another CrossPaste instance is already running (pid {pid})"
            ),
            Self::AlreadyRunning { running_pid: None } => {
                write!(f, "another CrossPaste instance is already running")
            }
            Self::StartupFailed(msg) => write!(f, "CrossPaste failed to start: {msg}"),
            Self::HostStopped => write!(f, "CrossPaste host is stopped"),
            Self::Database(msg) => write!(f, "database error: {msg}"),
            Self::PasteNotFound { paste_id } => write!(f, "paste {paste_id} was not found"),
            Self::TagNotFound { tag_id } => write!(f, "tag {tag_id} was not found"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::PasteboardUnavailable => write!(f, "system clipboard is unavailable"),
            Self::ClipboardWriteFailed(msg) => {
                write!(f, "failed to write paste to clipboard: {msg}")
            }
            Self::SyncFailed(msg) => write!(f, "sync failed: {msg}"),
        }
    }
}

impl std::error::Error for UiError {}

impl From<ServiceHostError> for UiError {
    fn from(error: ServiceHostError) -> Self {
        match error {
            ServiceHostError::AlreadyRunning { running_pid } => {
                Self::AlreadyRunning { running_pid }
            }
            other => Self::StartupFailed(other.to_string()),
        }
    }
}

impl From<PasteServiceError> for UiError {
    fn from(error: PasteServiceError) -> Self {
        match error {
            PasteServiceError::Database(msg) => Self::Database(msg),
            PasteServiceError::PasteNotFound { paste_id } => Self::PasteNotFound { paste_id },
            PasteServiceError::TagNotFound { tag_id } => Self::TagNotFound { tag_id },
            PasteServiceError::InvalidInput(msg) => Self::InvalidInput(msg),
            PasteServiceError::PasteboardUnavailable => Self::PasteboardUnavailable,
            PasteServiceError::ClipboardWriteFailed(msg) => Self::ClipboardWriteFailed(msg),
        }
    }
}
