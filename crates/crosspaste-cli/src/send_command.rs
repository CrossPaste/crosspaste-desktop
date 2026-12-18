//! Explicit headless entry point for sending a local file or image from history.

use std::ffi::OsString;
use std::process::ExitCode;

use crosspaste_app::bootstrap::Bootstrap;
use crosspaste_app::net::client_api::ClientApiError;
use crosspaste_app::sync::file_push_service::FileSendOutcome;

use crate::terminal_text::terminal_safe;

pub const SEND_COMMAND: &str = "send-file";
const USAGE: &str = "usage: crosspaste send-file <paste-id> <peer-id>\n\
                     Run the headless service first and wait for the target device to connect.";

#[derive(Debug, PartialEq, Eq)]
pub struct SendFile {
    paste_id: i64,
    peer: String,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<SendFile>, &'static str> {
    let mut args = args.into_iter().skip(1);
    if args.next().is_none_or(|arg| arg != SEND_COMMAND) {
        return Ok(None);
    }
    let paste_id = args
        .next()
        .and_then(|id| id.to_str()?.parse::<i64>().ok())
        .filter(|&id| id > 0)
        .ok_or(USAGE)?;
    let peer = args
        .next()
        .and_then(|peer| peer.into_string().ok())
        .filter(|peer| !peer.trim().is_empty())
        .ok_or(USAGE)?;
    if args.next().is_some() {
        return Err(USAGE);
    }
    Ok(Some(SendFile { paste_id, peer }))
}

pub async fn run(bootstrap: Bootstrap, command: SendFile) -> ExitCode {
    let Some(app) = crosspaste_app::app_module::open_with_logging(bootstrap) else {
        return ExitCode::FAILURE;
    };
    match app.send_file_paste(command.paste_id, &command.peer).await {
        Ok(FileSendOutcome::Pushed) => {
            println!("Sent paste {} to {}", command.paste_id, command.peer);
            ExitCode::SUCCESS
        }
        Ok(FileSendOutcome::PullAccepted) => {
            println!(
                "{} accepted a pull for paste {}",
                command.peer, command.paste_id
            );
            ExitCode::SUCCESS
        }
        Err(ClientApiError::Failure(error)) => {
            // The message is the peer's, printed terminal-safe.
            eprintln!(
                "File send failed ({}): {}",
                error.error_code,
                terminal_safe(&error.message)
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("File send failed: {error:?}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_one_positive_history_id_and_one_peer() {
        let parse_args = |args: &[&str]| parse(args.iter().map(OsString::from));
        assert_eq!(parse_args(&["crosspaste", "--headless"]), Ok(None));
        assert_eq!(
            parse_args(&["crosspaste", "send-file", "42", "phone"]),
            Ok(Some(SendFile {
                paste_id: 42,
                peer: "phone".into()
            }))
        );
        for args in [
            &[][..],
            &["-1", "phone"][..],
            &["42", ""][..],
            &["42", "phone", "tablet"][..],
        ] {
            let mut command = vec!["crosspaste", "send-file"];
            command.extend(args);
            assert_eq!(parse_args(&command), Err(USAGE));
        }
    }
}
