//! Direct and foreground headless service commands (`--headless`, `pair <host>`, `send-file`).

use std::ffi::OsString;
use std::process::ExitCode;

use crosspaste_app::app_module::open_with_logging;
use crosspaste_app::bootstrap;
use crosspaste_app::net::HostAndPort;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostError};

use crate::{pair_command, pin_display, send_command};

use super::{EXIT_ERROR, EXIT_OK, EXIT_USAGE, SendFileArgs};

pub(super) fn run_direct_pair(target: &str) -> ExitCode {
    let to: HostAndPort = match pair_command::parse_target(target) {
        Ok(to) => to,
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to start the async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let bootstrap = match bootstrap::bootstrap() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Error: CrossPaste failed to bootstrap: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    runtime.block_on(async move {
        let Some(app) = open_with_logging(bootstrap) else {
            return ExitCode::from(EXIT_ERROR);
        };
        match pair_command::run_pair(&app, &to).await {
            Ok(()) => ExitCode::from(EXIT_OK),
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(EXIT_ERROR)
            }
        }
    })
}

pub(super) fn run_direct_send_file(args: SendFileArgs) -> ExitCode {
    let parsed = match send_command::parse([
        OsString::from("crosspaste"),
        OsString::from(send_command::SEND_COMMAND),
        OsString::from(args.paste_id.to_string()),
        OsString::from(args.peer_id),
    ]) {
        Ok(Some(cmd)) => cmd,
        Ok(None) => return ExitCode::from(EXIT_USAGE),
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to start the async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let bootstrap = match bootstrap::bootstrap() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Error: CrossPaste failed to bootstrap: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    runtime.block_on(send_command::run(bootstrap, parsed))
}

pub(super) fn run_headless() -> ExitCode {
    let mut host = match ServiceHost::start(LaunchMode::Headless) {
        Ok(host) => host,
        Err(ServiceHostError::AlreadyRunning { running_pid }) => {
            let pid = running_pid
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            eprintln!(
                "Error: another CrossPaste instance is already running{pid}. \
                 Only one CrossPaste process (desktop app or headless daemon) can run per user."
            );
            return ExitCode::from(EXIT_ERROR);
        }
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    let pins = host.runtime_handle().zip(host.app()).map(|(rt, app)| {
        let sessions = app
            .pairing_protocol_v3_service()
            .session_store()
            .subscribe_ui_sessions();
        rt.spawn(pin_display::run(sessions))
    });
    tracing::info!("CrossPaste started in headless mode");
    host.block_on(shutdown_signal());
    if let Some(pins) = pins {
        pins.abort();
    }
    host.shutdown();
    tracing::info!("CrossPaste stopped");
    ExitCode::from(EXIT_OK)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!("failed to listen for Ctrl-C: {e}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(e) => {
                tracing::error!("failed to listen for SIGTERM: {e}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
