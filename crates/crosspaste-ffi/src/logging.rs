//! UniFFI logging bridge routing macOS (Swift) and Windows (C#) native shell logs into the
//! unified Rust rolling file logger (`<user_dir>/logs/crosspaste.log`).

use crosspaste_ui_core as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl From<LogLevel> for ui::ShellLogLevel {
    fn from(value: LogLevel) -> Self {
        match value {
            LogLevel::Error => Self::Error,
            LogLevel::Warn => Self::Warn,
            LogLevel::Info => Self::Info,
            LogLevel::Debug => Self::Debug,
        }
    }
}

/// Emits a log entry from a native desktop shell into the unified `crosspaste.log` pipeline.
#[uniffi::export]
pub fn shell_log(level: LogLevel, component: String, message: String) {
    ui::shell_log(level.into(), &component, &message);
}

/// Returns the active (or default resolved) `crosspaste.log` path on disk.
#[uniffi::export]
pub fn current_log_file_path() -> String {
    ui::current_log_file_path()
}

/// Appends a fatal native shell failure or unhandled exception record to `startup-failure.log`.
#[uniffi::export]
pub fn record_shell_crash_log(summary: String) -> Option<String> {
    ui::record_shell_crash_log(&summary)
}
