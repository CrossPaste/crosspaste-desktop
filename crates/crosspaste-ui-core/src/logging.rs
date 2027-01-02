//! Presentation-layer logging facade forwarding native shell logs and early CLI/Linux stderr
//! initialization to `crosspaste_app::logging`.

pub use crosspaste_app::logging::{ShellLogLevel, init_early_stderr as init_early_stderr_logging};

/// Emits a structured log line from a native desktop shell (macOS Swift / Windows C#) into the
/// unified Rust `tracing` pipeline (`<user_dir>/logs/crosspaste.log`), respecting runtime
/// `enableDebugMode` / `RUST_LOG` filtering.
pub fn shell_log(level: ShellLogLevel, component: &str, message: &str) {
    crosspaste_app::logging::emit_shell_log(level, component, message);
}

/// Returns the active log file path (`<user_dir>/logs/crosspaste.log`), or the resolved default
/// path when no file logger is currently attached.
pub fn current_log_file_path() -> String {
    crosspaste_app::logging::resolved_log_file_path()
        .display()
        .to_string()
}

/// Appends a fatal shell error or unhandled exception summary to `<logs_dir>/startup-failure.log`
/// using plain file I/O (safe even before `AppHost::start` or after shutdown).
pub fn record_shell_crash_log(summary: &str) -> Option<String> {
    crosspaste_app::logging::record_startup_failure(None, summary)
        .map(|path| path.display().to_string())
}
