use std::process::ExitCode;

fn main() -> ExitCode {
    crosspaste_cli::run_from_args(std::env::args_os())
}
