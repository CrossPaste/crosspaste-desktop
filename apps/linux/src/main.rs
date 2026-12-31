use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

use crosspaste_linux::controllers::launch::LaunchOptions;
use crosspaste_linux::controllers::session::SessionCapabilities;

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();

    // Handle direct CLI host modes (`--headless`, hidden `send-file`) before touching GTK4 or
    // probing display sessions so the thin `crosspaste` CLI can `exec` `crosspaste-linux` even
    // without DISPLAY / WAYLAND_DISPLAY.
    if let Some(exit_code) = try_run_direct_cli(&raw_args) {
        return exit_code;
    }

    let options = LaunchOptions::parse(&raw_args);

    if options.show_help {
        println!("{}", LaunchOptions::usage());
        return ExitCode::SUCCESS;
    }

    let capabilities = SessionCapabilities::probe_current();
    if options.probe_session {
        println!("{}", capabilities.format_report());
        return ExitCode::SUCCESS;
    }

    init_tracing();

    let exit_code = crosspaste_linux::ui::run(&raw_args, capabilities);
    if exit_code == gtk4::glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn try_run_direct_cli(raw_args: &[String]) -> Option<ExitCode> {
    let args = raw_args.get(1..)?;
    if args == ["--headless"] {
        init_tracing();
        return Some(crosspaste_ui_core::run_headless());
    }
    if args.first().map(String::as_str) == Some("send-file") {
        let paste_id = args
            .get(1)
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|&id| id > 0);
        let peer_id = args
            .get(2)
            .map(String::as_str)
            .filter(|p| !p.trim().is_empty());
        return Some(match (paste_id, peer_id, args.len()) {
            (Some(id), Some(peer), 3) => crosspaste_ui_core::run_send_file(id, peer),
            _ => {
                eprintln!("Error: {}", crosspaste_ui_core::SEND_FILE_USAGE);
                ExitCode::from(crosspaste_ui_core::DIRECT_EXIT_USAGE as u8)
            }
        });
    }
    None
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
