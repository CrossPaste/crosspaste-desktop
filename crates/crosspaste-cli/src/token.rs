//! Top-level `crosspaste token [--wait] [--timeout]` flow (1:1 port of Kotlin `TokenCommand.kt`).
//!
//! Displays the pairing code(s) when another device is pairing with this one, writing raw codes to
//! stdout (so `CODE=$(crosspaste token)` works) and all context/errors to stderr.

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use crosspaste_cli_protocol::api::{
    CliPairRequestDto, CliPairTokenDto, CliTokenArm, pair_credential,
};

use crate::format::sanitize_terminal_text;
use crate::transport::CliClientError;

pub const TOKEN_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Which acceptance-window arming a token fetch carries (`?arm=...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenFetchArm {
    /// Plain one-shot read: no arming.
    None,
    /// First fetch of a `--wait` invocation: opens the v3 acceptance window.
    Start,
    /// Subsequent `--wait` polls: extends the window without resetting budgets.
    Renew,
}

impl TokenFetchArm {
    pub const fn as_cli_arm(self) -> Option<CliTokenArm> {
        match self {
            Self::None => None,
            Self::Start => Some(CliTokenArm::Start),
            Self::Renew => Some(CliTokenArm::Renew),
        }
    }

    pub fn request_path(self) -> String {
        match self.as_cli_arm() {
            Some(arm) => format!("/cli/pair/token?arm={}", arm.as_query()),
            None => "/cli/pair/token".to_owned(),
        }
    }
}

/// Output sink for [`execute_token`], injectable for unit tests.
pub trait TokenIo {
    fn stdout(&mut self, line: &str);
    fn stderr(&mut self, line: &str);
}

pub struct StdTokenIo;

impl TokenIo for StdTokenIo {
    fn stdout(&mut self, line: &str) {
        println!("{line}");
    }

    fn stderr(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

/// Executes the complete `crosspaste token` flow under a fixed wall-clock `deadline`.
///
/// Returns `Ok(0)` on success, `Ok(1)` on missing/timed-out pairing or old-app 404, and
/// propagates other [`CliClientError`]s (such as [`CliClientError::AppNotRunning`]) to `run_cli`.
pub async fn execute_token<FFetch, Fut>(
    wait: bool,
    timeout_seconds: u64,
    deadline: Instant,
    json: bool,
    poll_interval: Duration,
    io: &mut impl TokenIo,
    mut fetch: FFetch,
) -> Result<u8, CliClientError>
where
    FFetch: FnMut(TokenFetchArm) -> Fut,
    Fut: Future<Output = Result<CliPairTokenDto, CliClientError>>,
{
    match execute_token_inner(
        wait,
        timeout_seconds,
        deadline,
        json,
        poll_interval,
        io,
        &mut fetch,
    )
    .await
    {
        Ok(code) => Ok(code),
        Err(err) if is_token_route_missing(&err) => {
            io.stderr(
                "Error: The running CrossPaste app is too old for this command; update it first.",
            );
            Ok(1)
        }
        Err(err) => Err(err),
    }
}

async fn execute_token_inner<FFetch, Fut>(
    wait: bool,
    timeout_seconds: u64,
    deadline: Instant,
    json: bool,
    poll_interval: Duration,
    io: &mut impl TokenIo,
    fetch: &mut FFetch,
) -> Result<u8, CliClientError>
where
    FFetch: FnMut(TokenFetchArm) -> Fut,
    Fut: Future<Output = Result<CliPairTokenDto, CliClientError>>,
{
    let mut snapshot = if wait {
        fetch_within_deadline(deadline, || fetch(TokenFetchArm::Start))
            .await?
            .unwrap_or_default()
    } else {
        fetch(TokenFetchArm::None).await?
    };

    if wait && snapshot.requests.is_empty() && Instant::now() < deadline {
        io.stderr("Waiting for a pairing request... (Ctrl-C to stop)");
        if let Some(found) =
            await_pairing_requests(deadline, poll_interval, || fetch(TokenFetchArm::Renew)).await?
        {
            snapshot = found;
        }
    }

    // A timed-out `--wait` falls through with the empty snapshot so `--json` always prints one
    // snapshot to stdout and signals failure via exit code 1.
    if json {
        let encoded = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| CliClientError::Other(format!("Failed to format JSON output: {e}")))?;
        io.stdout(&encoded);
        return Ok(if snapshot.requests.is_empty() { 1 } else { 0 });
    }

    if snapshot.requests.is_empty() {
        io.stderr(&format!(
            "Error: {}",
            no_pairing_message(wait, timeout_seconds)
        ));
        return Ok(1);
    }

    for request in &snapshot.requests {
        io.stderr(&format!(
            "Pairing request from '{}':",
            requester_label(request)
        ));
        io.stdout(&request.token);
    }
    if snapshot.requests.len() == 1 {
        io.stderr("Enter this code on the initiating device.");
    } else {
        io.stderr("Enter each code on its initiating device.");
    }
    if snapshot
        .requests
        .iter()
        .any(|r| r.credential_type == pair_credential::V3_PIN)
    {
        io.stderr("Codes rotate every 30 seconds; rerun token for the current code.");
    }
    Ok(0)
}

async fn fetch_within_deadline<FFetch, Fut>(
    deadline: Instant,
    mut fetch: FFetch,
) -> Result<Option<CliPairTokenDto>, CliClientError>
where
    FFetch: FnMut() -> Fut,
    Fut: Future<Output = Result<CliPairTokenDto, CliClientError>>,
{
    let now = Instant::now();
    if now >= deadline {
        return Ok(None);
    }
    let remaining = deadline.saturating_duration_since(now);
    match tokio::time::timeout(remaining, fetch()).await {
        Ok(res) => res.map(Some),
        Err(_elapsed) => Ok(None),
    }
}

/// Polls `fetch` every `poll_interval` until a pairing request appears or `deadline` passes.
/// Each round (sleep + fetch) is bounded by the remaining wall-clock budget.
pub async fn await_pairing_requests<FFetch, Fut>(
    deadline: Instant,
    poll_interval: Duration,
    mut fetch: FFetch,
) -> Result<Option<CliPairTokenDto>, CliClientError>
where
    FFetch: FnMut() -> Fut,
    Fut: Future<Output = Result<CliPairTokenDto, CliClientError>>,
{
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let round = tokio::time::timeout(remaining, async {
            tokio::time::sleep(poll_interval).await;
            fetch().await
        })
        .await;
        match round {
            Err(_elapsed) => return Ok(None),
            Ok(Err(err)) => return Err(err),
            Ok(Ok(snapshot)) => {
                if !snapshot.requests.is_empty() {
                    return Ok(Some(snapshot));
                }
            }
        }
    }
    Ok(None)
}

/// Display label for a requester, sanitized at the terminal boundary so untrusted peer names or
/// instance IDs can never inject control sequences.
pub fn requester_label(request: &CliPairRequestDto) -> String {
    if let Some(name) = &request.device_name {
        let sanitized = sanitize_terminal_text(name);
        if !sanitized.trim().is_empty() {
            return sanitized;
        }
    }
    let fallback = sanitize_terminal_text(&request.app_instance_id);
    if fallback.trim().is_empty() {
        "unknown device".to_owned()
    } else {
        fallback
    }
}

/// A 404 without a structured server message means the route does not exist (older app).
pub fn is_token_route_missing(err: &CliClientError) -> bool {
    matches!(
        err,
        CliClientError::Http {
            status: 404,
            has_server_message: false,
            ..
        }
    )
}

pub fn no_pairing_message(waited: bool, timeout_seconds: u64) -> String {
    if waited {
        format!("No pairing request arrived within {timeout_seconds}s.")
    } else {
        "No pairing in progress. Start pairing from the other device (crosspaste pair), or rerun with --wait."
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct RecordingIo {
        out: Vec<String>,
        err: Vec<String>,
    }

    impl TokenIo for RecordingIo {
        fn stdout(&mut self, line: &str) {
            self.out.push(line.to_owned());
        }

        fn stderr(&mut self, line: &str) {
            self.err.push(line.to_owned());
        }
    }

    fn req(id: &str, name: Option<&str>, token: &str) -> CliPairRequestDto {
        CliPairRequestDto {
            app_instance_id: id.to_owned(),
            device_name: name.map(ToOwned::to_owned),
            token: token.to_owned(),
            credential_type: pair_credential::V2_SAS.to_owned(),
            pin_expires_at: None,
            token_generation: None,
        }
    }

    #[tokio::test]
    async fn active_request_prints_only_token_to_stdout() {
        let mut io = RecordingIo::default();
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| async {
                Ok(CliPairTokenDto {
                    requests: vec![req("peer-1", Some("Laptop"), "123456")],
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 0);
        assert_eq!(io.out, vec!["123456"]);
        assert_eq!(
            io.err,
            vec![
                "Pairing request from 'Laptop':",
                "Enter this code on the initiating device.",
            ]
        );
    }

    #[tokio::test]
    async fn concurrent_requests_each_print_their_own_token() {
        let mut io = RecordingIo::default();
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| async {
                Ok(CliPairTokenDto {
                    requests: vec![
                        req("peer-1", Some("Laptop"), "111111"),
                        req("peer-2", None, "222222"),
                    ],
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 0);
        assert_eq!(io.out, vec!["111111", "222222"]);
        assert!(
            io.err
                .contains(&"Pairing request from 'Laptop':".to_owned())
        );
        assert!(
            io.err
                .contains(&"Pairing request from 'peer-2':".to_owned())
        );
        assert!(
            io.err
                .contains(&"Enter each code on its initiating device.".to_owned())
        );
    }

    #[tokio::test]
    async fn no_request_without_wait_fails_with_guidance() {
        let mut io = RecordingIo::default();
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| async { Ok(CliPairTokenDto::default()) },
        )
        .await
        .unwrap();
        assert_eq!(exit, 1);
        assert!(io.out.is_empty());
        assert!(io.err[0].contains("No pairing in progress"));
    }

    #[tokio::test(start_paused = true)]
    async fn wait_arms_start_then_renew_and_returns_when_request_arrives() {
        let mut io = RecordingIo::default();
        let mut arms = Vec::new();
        let exit = execute_token(
            true,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            Duration::from_millis(500),
            &mut io,
            |arm| {
                arms.push(arm);
                let count = arms.len();
                async move {
                    if count >= 3 {
                        Ok(CliPairTokenDto {
                            requests: vec![req("peer-1", Some("Laptop"), "123456")],
                        })
                    } else {
                        Ok(CliPairTokenDto::default())
                    }
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 0);
        assert_eq!(io.out, vec!["123456"]);
        assert_eq!(
            arms,
            vec![
                TokenFetchArm::Start,
                TokenFetchArm::Renew,
                TokenFetchArm::Renew
            ]
        );
        assert!(
            io.err
                .contains(&"Waiting for a pairing request... (Ctrl-C to stop)".to_owned())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn wait_cuts_blocking_first_fetch_at_deadline_and_json_prints_empty_snapshot() {
        let mut io = RecordingIo::default();
        let deadline = Instant::now() + Duration::from_secs(1);
        let exit = execute_token(
            true,
            1,
            deadline,
            false,
            Duration::from_millis(500),
            &mut io,
            |_| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(CliPairTokenDto {
                    requests: vec![req("peer-1", Some("Laptop"), "123456")],
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 1);
        assert!(io.out.is_empty());
        assert!(
            io.err
                .last()
                .unwrap()
                .contains("No pairing request arrived within 1s.")
        );

        // JSON mode prints an empty snapshot on timeout with exit code 1.
        let mut json_io = RecordingIo::default();
        let exit = execute_token(
            true,
            1,
            Instant::now() + Duration::from_secs(1),
            true,
            Duration::from_millis(500),
            &mut json_io,
            |_| async { Ok(CliPairTokenDto::default()) },
        )
        .await
        .unwrap();
        assert_eq!(exit, 1);
        let parsed: CliPairTokenDto = serde_json::from_str(&json_io.out[0]).unwrap();
        assert!(parsed.requests.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn wait_with_already_expired_deadline_fails_without_fetching() {
        let deadline = Instant::now() + Duration::from_secs(1);
        tokio::time::advance(Duration::from_secs(2)).await;
        let mut io = RecordingIo::default();
        let mut fetches = 0usize;
        let exit = execute_token(
            true,
            1,
            deadline,
            false,
            Duration::from_millis(500),
            &mut io,
            |_| {
                fetches += 1;
                async {
                    Ok(CliPairTokenDto {
                        requests: vec![req("peer-1", Some("Laptop"), "123456")],
                    })
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 1);
        assert_eq!(fetches, 0);
        assert!(io.out.is_empty());
        assert!(io.err[0].contains("No pairing request arrived within 1s."));
    }

    #[tokio::test]
    async fn old_app_404_maps_to_update_hint_while_other_errors_propagate() {
        let mut io = RecordingIo::default();
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| async {
                Err(CliClientError::Http {
                    status: 404,
                    message: "not found".into(),
                    has_server_message: false,
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 1);
        assert!(io.err[0].contains("too old"));

        let err = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| async {
                Err(CliClientError::Http {
                    status: 500,
                    message: "boom".into(),
                    has_server_message: true,
                })
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 500, .. }));
    }

    #[tokio::test]
    async fn v3_pin_prints_rotation_hint_and_json_carries_v3_fields() {
        let mut io = RecordingIo::default();
        let v3_req = CliPairRequestDto {
            app_instance_id: "peer-1".into(),
            device_name: Some("Laptop".into()),
            token: "654321".into(),
            credential_type: pair_credential::V3_PIN.into(),
            pin_expires_at: Some(1_000),
            token_generation: Some(3),
        };
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            false,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |_| {
                let r = v3_req.clone();
                async move { Ok(CliPairTokenDto { requests: vec![r] }) }
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 0);
        assert_eq!(io.out, vec!["654321"]);
        assert!(io.err.last().unwrap().contains("rotate every 30 seconds"));

        let mut json_io = RecordingIo::default();
        let exit = execute_token(
            false,
            600,
            Instant::now() + Duration::from_secs(600),
            true,
            TOKEN_POLL_INTERVAL,
            &mut json_io,
            |_| {
                let r = v3_req.clone();
                async move { Ok(CliPairTokenDto { requests: vec![r] }) }
            },
        )
        .await
        .unwrap();
        assert_eq!(exit, 0);
        assert!(json_io.out[0].contains("\"credentialType\": \"v3-pin\""));
        assert!(json_io.out[0].contains("\"pinExpiresAt\": 1000"));
        assert!(json_io.out[0].contains("\"tokenGeneration\": 3"));
    }

    #[test]
    fn requester_label_sanitizes_untrusted_names() {
        assert_eq!(
            requester_label(&req("peer-1", Some("evil\x1b]0;pwned\x07-name"), "123456")),
            "evil]0;pwned-name"
        );
        assert_eq!(
            requester_label(&req("peer-1", Some("\x1b\x07"), "123456")),
            "peer-1"
        );
        assert_eq!(
            requester_label(&req("\x1b\x07", None, "123456")),
            "unknown device"
        );
        assert_eq!(requester_label(&req("peer-1", None, "123456")), "peer-1");
    }

    #[test]
    fn route_missing_and_no_pairing_messages_match_kotlin() {
        assert!(is_token_route_missing(&CliClientError::Http {
            status: 404,
            message: "nf".into(),
            has_server_message: false,
        }));
        assert!(!is_token_route_missing(&CliClientError::Http {
            status: 404,
            message: "nf".into(),
            has_server_message: true,
        }));
        assert!(!is_token_route_missing(&CliClientError::AppNotRunning));

        assert_eq!(
            no_pairing_message(true, 30),
            "No pairing request arrived within 30s."
        );
        assert_eq!(
            no_pairing_message(false, 30),
            "No pairing in progress. Start pairing from the other device (crosspaste pair), or rerun with --wait."
        );
    }
}
