use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

use crosspaste_linux::controllers::launch::LaunchOptions;
use crosspaste_linux::controllers::session::SessionCapabilities;

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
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

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
