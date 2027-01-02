//! Shared foreground headless service (`--headless`) and direct file-send (`send-file`)
//! entry points invoked by standalone `crosspaste`, macOS `CrossPaste`, Windows
//! `crosspaste_ffi.dll`, and Linux `crosspaste-linux`.

use std::process::ExitCode;

use crosspaste_cli_protocol::terminal_text::terminal_safe;

use crate::app_module;
use crate::bootstrap::{self, Bootstrap};
use crate::net::client_api::ClientApiError;
use crate::sync::file_push_service::FileSendOutcome;
use crate::{LaunchMode, ServiceHost, ServiceHostError};

use super::pin_display;

pub const DIRECT_EXIT_OK: i32 = 0;
pub const DIRECT_EXIT_ERROR: i32 = 1;
pub const DIRECT_EXIT_USAGE: i32 = 2;

pub const SEND_FILE_USAGE: &str = "usage: crosspaste send-file <paste-id> <peer-id>\n\
    Run the headless service first and wait for the target device to connect.";

/// Runs the CrossPaste headless sync daemon in the foreground until Ctrl-C or SIGTERM.
pub fn run_headless_exit_code() -> i32 {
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
            return DIRECT_EXIT_ERROR;
        }
        Err(error) => {
            tracing::error!("{error}");
            eprintln!("Error: {error}");
            return DIRECT_EXIT_ERROR;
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
    DIRECT_EXIT_OK
}

pub fn run_headless() -> ExitCode {
    ExitCode::from(run_headless_exit_code().clamp(0, 255) as u8)
}

/// Runs the direct file/image send helper (`crosspaste send-file <paste-id> <peer-id>`).
pub fn run_send_file_exit_code(paste_id: i64, peer_id: &str) -> i32 {
    if paste_id <= 0 || peer_id.trim().is_empty() {
        eprintln!("Error: {SEND_FILE_USAGE}");
        return DIRECT_EXIT_USAGE;
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to start the async runtime: {err}");
            return DIRECT_EXIT_ERROR;
        }
    };
    let bootstrap = match bootstrap::bootstrap() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Error: CrossPaste failed to bootstrap: {err}");
            return DIRECT_EXIT_ERROR;
        }
    };
    runtime.block_on(run_send_file_with_bootstrap(bootstrap, paste_id, peer_id))
}

pub fn run_send_file(paste_id: i64, peer_id: &str) -> ExitCode {
    ExitCode::from(run_send_file_exit_code(paste_id, peer_id).clamp(0, 255) as u8)
}

async fn run_send_file_with_bootstrap(bootstrap: Bootstrap, paste_id: i64, peer: &str) -> i32 {
    let Some(app) = app_module::open_with_logging(bootstrap) else {
        return DIRECT_EXIT_ERROR;
    };
    match app.send_file_paste(paste_id, peer).await {
        Ok(FileSendOutcome::Pushed) => {
            println!("Sent paste {paste_id} to {peer}");
            DIRECT_EXIT_OK
        }
        Ok(FileSendOutcome::PullAccepted) => {
            println!("{peer} accepted a pull for paste {paste_id}");
            DIRECT_EXIT_OK
        }
        Err(ClientApiError::Failure(error)) => {
            // The message is the peer's, printed terminal-safe.
            eprintln!(
                "File send failed ({}): {}",
                error.error_code,
                terminal_safe(&error.message)
            );
            DIRECT_EXIT_ERROR
        }
        Err(error) => {
            eprintln!("File send failed: {error:?}");
            DIRECT_EXIT_ERROR
        }
    }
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
