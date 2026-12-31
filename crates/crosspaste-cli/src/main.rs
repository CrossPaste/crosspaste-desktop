use std::process::ExitCode;

#[cfg(feature = "embedded-daemon")]
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    // Only initialize stderr tracing when running the in-process headless daemon, keeping normal
    // CLI stdout/stderr clean. In thin desktop builds (`--no-default-features`), `--headless`
    // delegates to the sibling host binary / FFI library which owns its own runtime.
    #[cfg(feature = "embedded-daemon")]
    if std::env::args_os().any(|arg| arg == "--headless") {
        init_logging();
    }
    crosspaste_cli::run_from_args(std::env::args_os())
}

/// Logs go to stderr so stdout stays free for CLI output.
#[cfg(feature = "embedded-daemon")]
fn init_logging() {
    let (filter, invalid) = match EnvFilter::try_from_default_env() {
        Ok(filter) => (filter, None),
        Err(e) => {
            let invalid = std::env::var_os(EnvFilter::DEFAULT_ENV).map(|_| e);
            (EnvFilter::new("info"), invalid)
        }
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    if let Some(e) = invalid {
        tracing::warn!(
            "invalid {}, falling back to info: {e}",
            EnvFilter::DEFAULT_ENV
        );
    }
}
