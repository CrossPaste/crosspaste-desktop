use std::process::ExitCode;

fn main() -> ExitCode {
    // Only initialize early stderr tracing when running the in-process headless daemon, keeping
    // normal CLI stdout/stderr clean. Once `ServiceHost::start` acquires `app.lock`, it attaches
    // the rolling `<user_dir>/logs/crosspaste.log` file writer and live `enableDebugMode` watcher.
    #[cfg(feature = "embedded-daemon")]
    if std::env::args_os().any(|arg| arg == "--headless") {
        crosspaste_app::logging::init_early_stderr();
    }
    crosspaste_cli::run_from_args(std::env::args_os())
}
