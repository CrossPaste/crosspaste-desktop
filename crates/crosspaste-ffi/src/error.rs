use std::fmt;

use crosspaste_ui_core as ui;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum CrossPasteError {
    AlreadyRunning { running_pid: Option<String> },
    StartupFailed { message: String },
    HostStopped,
    Database { message: String },
    PasteNotFound { paste_id: i64 },
    TagNotFound { tag_id: i64 },
    InvalidInput { message: String },
    PasteboardUnavailable,
    ClipboardWriteFailed { message: String },
    SyncFailed { message: String },
}

impl fmt::Display for CrossPasteError {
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
            Self::StartupFailed { message } => write!(f, "CrossPaste failed to start: {message}"),
            Self::HostStopped => write!(f, "CrossPaste host is stopped"),
            Self::Database { message } => write!(f, "database error: {message}"),
            Self::PasteNotFound { paste_id } => write!(f, "paste {paste_id} was not found"),
            Self::TagNotFound { tag_id } => write!(f, "tag {tag_id} was not found"),
            Self::InvalidInput { message } => write!(f, "invalid input: {message}"),
            Self::PasteboardUnavailable => write!(f, "system clipboard is unavailable"),
            Self::ClipboardWriteFailed { message } => {
                write!(f, "failed to write paste to clipboard: {message}")
            }
            Self::SyncFailed { message } => write!(f, "sync failed: {message}"),
        }
    }
}

impl std::error::Error for CrossPasteError {}

impl From<ui::UiError> for CrossPasteError {
    fn from(error: ui::UiError) -> Self {
        match error {
            ui::UiError::AlreadyRunning { running_pid } => Self::AlreadyRunning { running_pid },
            ui::UiError::StartupFailed(message) => Self::StartupFailed { message },
            ui::UiError::HostStopped => Self::HostStopped,
            ui::UiError::Database(message) => Self::Database { message },
            ui::UiError::PasteNotFound { paste_id } => Self::PasteNotFound { paste_id },
            ui::UiError::TagNotFound { tag_id } => Self::TagNotFound { tag_id },
            ui::UiError::InvalidInput(message) => Self::InvalidInput { message },
            ui::UiError::PasteboardUnavailable => Self::PasteboardUnavailable,
            ui::UiError::ClipboardWriteFailed(message) => Self::ClipboardWriteFailed { message },
            ui::UiError::SyncFailed(message) => Self::SyncFailed { message },
        }
    }
}
