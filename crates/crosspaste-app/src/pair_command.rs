//! `crosspaste pair <host>[:port]`: an interim development command that pairs this device, as
//! the initiator, with a running peer, so pairing v3 can be checked against a real peer before
//! the UI exists. It follows Kotlin `PairingV3UiController` (`startPairing`, `submitPin`,
//! `recover`) and is replaced by the port of the Kotlin CLI (`CliPairingService`).
//!
//! The trusted key is written to `crosspaste.db`, so it outlives the command; registering the
//! peer for sync comes with the sync engine.

use std::io::{self, BufRead, Write};

use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode::*;
use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::pairing::PROTOCOL_VERSION;

use crate::app_module::AppModule;
use crate::config::DEFAULT_PORT;
use crate::device::is_self_sync_info;
use crate::net::HostAndPort;
use crate::net::client_api::ClientApiError;
use crate::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};
use crate::terminal_text::terminal_safe;

pub const PAIR_COMMAND: &str = "pair";

/// `host`, `host:port`, an IPv6 literal, or `[ipv6]:port`. The port defaults to Kotlin's
/// default server port.
pub fn parse_target(arg: &str) -> Result<HostAndPort, String> {
    let (host, port) = if let Some(bracketed) = arg.strip_prefix('[') {
        let (host, rest) = bracketed
            .split_once(']')
            .ok_or_else(|| format!("missing ] in {arg}"))?;
        match rest {
            "" => (host, None),
            _ => match rest.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None => return Err(format!("unexpected {rest} after ] in {arg}")),
            },
        }
    } else {
        match arg.split_once(':') {
            // One colon is host:port; more is a bare IPv6 literal.
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (arg, None),
        }
    };
    if host.is_empty() {
        return Err(format!("missing host in {arg}"));
    }
    let port = match port {
        None => DEFAULT_PORT,
        Some(port) => port
            .parse()
            .ok()
            .filter(|&port| port != 0)
            .ok_or_else(|| format!("invalid port in {arg}"))?,
    };
    Ok(HostAndPort::new(host, port))
}

pub async fn run_pair(app: &AppModule, to: &HostAndPort) -> Result<(), String> {
    let peer = app
        .sync_client_api
        .sync_info(to)
        .await
        .map_err(|e| format!("cannot reach {to}: {e:?}"))?;
    validate_pair_target(
        &app.app_info().app_instance_id,
        &app.sync_manager().local_device_id(),
        &peer,
    )?;
    let peer_id = peer.app_info.app_instance_id;
    let device_name = peer.endpoint_info.device_name;
    // The peer's own claims, printed terminal-safe; the pairing itself uses them as sent.
    let peer_name = terminal_safe(&device_name).into_owned();
    if peer.app_info.pairing_version.unwrap_or(0) < PROTOCOL_VERSION {
        return Err(format!("{peer_name} does not support pairing v3"));
    }
    println!(
        "Pairing with {peer_name} ({}) at {to}",
        terminal_safe(&peer_id)
    );

    // Kotlin `showPairingCode`: the peer shows its PIN and opens its acceptance window.
    if let Err(e) = app.sync_client_api.show_pairing_code(to).await {
        return Err(show_pairing_code_failure(&e, &peer_name));
    }

    let service = &app.pairing_protocol_v3_service;
    let session_id = match service.start_pairing(&peer_id, &device_name, to).await {
        PairingV3StartResult::Started {
            session_id,
            peer_key_fingerprint_display,
            ..
        } => {
            println!(
                "Key fingerprint of {peer_name}: {peer_key_fingerprint_display} \
                 (check it matches the one on its screen)"
            );
            session_id
        }
        PairingV3StartResult::Refused(code) => {
            return Err(format!("{peer_name} refused: {code:?}"));
        }
        PairingV3StartResult::NetworkError(e) => {
            return Err(format!("{peer_name} is unavailable: {e:?}"));
        }
    };
    pair_session(service, &session_id, &peer_name, to, read_pin).await
}

fn validate_pair_target(
    local_app_instance_id: &str,
    local_device_id: &str,
    peer: &SyncInfo,
) -> Result<(), String> {
    if is_self_sync_info(local_app_instance_id, local_device_id, peer) {
        return Err("cannot pair with this device".to_owned());
    }
    Ok(())
}

/// Kotlin `ShowPairingCodeResult`: a peer that refuses to show its code is not accepting
/// pairing requests; any other failure means it is unavailable.
fn show_pairing_code_failure(error: &ClientApiError, peer_name: &str) -> String {
    let not_accepting = [
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code(),
        StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code(),
    ];
    if error
        .error_code()
        .is_some_and(|c| not_accepting.contains(&c))
    {
        format!("{peer_name} does not accept pairing requests; open Add Device on it and retry")
    } else {
        format!("{peer_name} is unavailable: {error:?}")
    }
}

/// Drives a started session to the end. A session that cannot complete is cancelled, which
/// also tells the peer, as Kotlin does before a restart.
async fn pair_session(
    service: &PairingProtocolV3Service,
    session_id: &str,
    peer_name: &str,
    to: &HostAndPort,
    next_pin: impl AsyncFnMut(&str) -> Result<String, String>,
) -> Result<(), String> {
    let paired = enter_pins(service, session_id, peer_name, to, next_pin).await;
    if paired.is_err() {
        service.cancel_session(session_id, Some(to)).await;
    }
    paired
}

/// What to do after a PIN attempt: Kotlin `PairingV3PinResult.toUiResult` and `pinRecovery`.
#[derive(Debug, PartialEq, Eq)]
enum PinRecovery {
    Paired,
    /// The generation is spent: fetch the current offer and ask for the PIN again.
    RefreshOffer,
    /// The session holds a verified transcript; the commit can be sent again without a PIN.
    RetryCommit,
    /// The proof response was lost; only a fresh session converges both sides.
    Restart,
    None,
}

fn pin_recovery(result: &PairingV3PinResult) -> PinRecovery {
    match result {
        PairingV3PinResult::Paired { .. } => PinRecovery::Paired,
        PairingV3PinResult::Refused(
            PairingPinExpired | PairingProofInvalid | PairingRateLimited,
        ) => PinRecovery::RefreshOffer,
        PairingV3PinResult::Refused(_) => PinRecovery::None,
        PairingV3PinResult::NetworkError {
            commit_pending: true,
            ..
        } => PinRecovery::RetryCommit,
        PairingV3PinResult::NetworkError {
            commit_pending: false,
            ..
        } => PinRecovery::Restart,
    }
}

/// Reads PINs until the pairing completes or cannot be recovered without a new session. An
/// interrupted commit is retried once.
///
/// After a spent generation the offer is refreshed once the next PIN is read, not at once: the
/// peer rotates its PIN asynchronously, and by the time the user has read the new PIN the new
/// generation exists (Kotlin's dialog refreshes when the user retries, for the same reason).
async fn enter_pins(
    service: &PairingProtocolV3Service,
    session_id: &str,
    peer_name: &str,
    to: &HostAndPort,
    mut next_pin: impl AsyncFnMut(&str) -> Result<String, String>,
) -> Result<(), String> {
    let mut refresh_first = false;
    loop {
        let pin = next_pin(peer_name).await?;
        if std::mem::take(&mut refresh_first) {
            let refreshed = service.refresh_offer(session_id, to).await;
            if !matches!(refreshed, PairingV3RefreshResult::Refreshed { .. }) {
                return Err(format!("cannot get a new PIN: {refreshed:?}"));
            }
        }
        let mut result = service.submit_pin(session_id, &pin, to).await;
        if pin_recovery(&result) == PinRecovery::RetryCommit {
            println!("The pairing was not finalized; retrying the commit");
            result = service.retry_commit(session_id, to).await;
        }
        match pin_recovery(&result) {
            PinRecovery::Paired => {
                println!("Paired with {peer_name}");
                return Ok(());
            }
            PinRecovery::RefreshOffer => {
                println!("{}", pin_failure(&result, peer_name));
                refresh_first = true;
            }
            // Either the commit did not reach the peer or this device could not save the
            // peer's key (the log says which); the peer is not blamed for the latter.
            PinRecovery::RetryCommit => {
                return Err(format!(
                    "the pairing was not finalized ({result:?}); check the log and run the \
                     command again"
                ));
            }
            PinRecovery::Restart => {
                return Err(format!(
                    "{peer_name} did not answer the proof ({result:?}); run the command again"
                ));
            }
            PinRecovery::None => return Err(format!("pairing failed: {result:?}")),
        }
    }
}

/// What to tell the user before the next PIN. A wrong or expired PIN spent the generation, so
/// the peer shows a new one; a rate-limited proof never reached the generation, so the same
/// PIN stays valid.
fn pin_failure(result: &PairingV3PinResult, peer_name: &str) -> String {
    let new_pin = format!("enter the new PIN once {peer_name} shows it");
    match result {
        PairingV3PinResult::Refused(PairingProofInvalid) => format!("Incorrect PIN; {new_pin}"),
        PairingV3PinResult::Refused(PairingPinExpired) => format!("The PIN expired; {new_pin}"),
        _ => "Too many attempts; wait a moment, then enter the same PIN again".to_owned(),
    }
}

async fn read_pin(peer_name: &str) -> Result<String, String> {
    let prompt = format!("Enter the PIN shown on {peer_name}: ");
    tokio::task::spawn_blocking(move || {
        print!("{prompt}");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        let read = io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("cancelled".to_owned());
        }
        Ok(line.trim().to_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::Ordering;

    use crosspaste_core::net::fail::FailResponse;

    use super::*;
    use crate::pairing::session_state::PairingSessionState::*;
    use crate::pairing::test_support::{Options, Pair, pair};

    #[test]
    fn target_forms() {
        let target = |host, port| Ok(HostAndPort::new(host, port));
        assert_eq!(parse_target("192.168.1.20"), target("192.168.1.20", 13129));
        assert_eq!(parse_target("mac.local:13200"), target("mac.local", 13200));
        assert_eq!(parse_target("fe80::1"), target("fe80::1", 13129));
        assert_eq!(parse_target("[::1]"), target("::1", 13129));
        assert_eq!(parse_target("[::1]:13200"), target("::1", 13200));
        assert_eq!(
            parse_target("[::1]:13200").unwrap().url("x"),
            "http://[::1]:13200/x"
        );
    }

    #[test]
    fn invalid_targets() {
        for arg in [
            "host:port",
            ":13129",
            "h:0",
            "h:70000",
            "[::1",
            "[::1]x",
            "[]:1",
        ] {
            assert!(parse_target(arg).is_err(), "{arg}");
        }
    }

    /// Kotlin `PairingV3UiControllerTest`: every PIN result maps to the same recovery.
    #[test]
    fn pin_recovery_matches_kotlin() {
        let network = |commit_pending| PairingV3PinResult::NetworkError {
            failure: ClientApiError::UnknownError,
            commit_pending,
        };
        let cases = [
            (
                PairingV3PinResult::Paired {
                    peer_app_instance_id: "p".into(),
                },
                PinRecovery::Paired,
            ),
            (
                PairingV3PinResult::Refused(PairingProofInvalid),
                PinRecovery::RefreshOffer,
            ),
            (
                PairingV3PinResult::Refused(PairingPinExpired),
                PinRecovery::RefreshOffer,
            ),
            (
                PairingV3PinResult::Refused(PairingRateLimited),
                PinRecovery::RefreshOffer,
            ),
            (network(true), PinRecovery::RetryCommit),
            (network(false), PinRecovery::Restart),
            (
                PairingV3PinResult::Refused(PairingIdentityInvalid),
                PinRecovery::None,
            ),
            (
                PairingV3PinResult::Refused(PairingRejected),
                PinRecovery::None,
            ),
        ];
        for (result, recovery) in cases {
            assert_eq!(pin_recovery(&result), recovery, "{result:?}");
        }
        let message = |code| pin_failure(&PairingV3PinResult::Refused(code), "Phone");
        assert_ne!(message(PairingPinExpired), message(PairingProofInvalid));
        assert!(message(PairingProofInvalid).contains("new PIN"));
        assert!(message(PairingRateLimited).contains("same PIN"));
    }

    #[test]
    fn remote_refusal_to_show_the_code_is_not_accepting() {
        let refused = |code: StandardErrorCode| {
            ClientApiError::Failure(FailResponse {
                error_code: code.code(),
                message: String::new(),
            })
        };
        for code in [
            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED,
            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED,
        ] {
            assert!(show_pairing_code_failure(&refused(code), "Phone").contains("Add Device"));
        }
        let unreachable = show_pairing_code_failure(&ClientApiError::ConnectionRefused, "Phone");
        assert!(unreachable.contains("unavailable"));
    }

    impl Pair {
        /// Runs the command's session loop with scripted PINs; `None` stands for the PIN the
        /// acceptor shows, read once it shows one, as a user would.
        async fn run(&self, session_id: &str, pins: Vec<Option<&str>>) -> Result<(), String> {
            let mut pins: VecDeque<_> = pins.into();
            pair_session(
                &self.initiator,
                session_id,
                "Acceptor",
                &self.to,
                async |_: &str| match pins.pop_front() {
                    Some(Some(pin)) => Ok(pin.to_owned()),
                    Some(None) => {
                        self.wait_for_acceptor(|card| {
                            card.state == PinAvailable && card.pin.is_some()
                        })
                        .await;
                        Ok(self.displayed_pin())
                    }
                    None => Err("no more PINs".to_owned()),
                },
            )
            .await
        }
    }

    fn wrong(pin: &str) -> String {
        let last = (pin.as_bytes()[5] - b'0' + 1) % 10;
        format!("{}{last}", &pin[..5])
    }

    #[tokio::test]
    async fn wrong_pin_refreshes_and_the_next_pin_pairs() {
        let p = pair(Options::default());
        let (session_id, _) = p.started().await;
        let wrong_pin = wrong(&p.displayed_pin());

        let paired = p.run(&session_id, vec![Some(&wrong_pin), None]).await;
        assert_eq!(paired, Ok(()));
        assert_eq!(p.initiator_state(&session_id), Trusted);
    }

    #[tokio::test]
    async fn interrupted_commit_is_retried_once() {
        let p = pair(Options::default());
        let (session_id, _) = p.started().await;
        // Three failures exhaust the service's own commit attempts; the command's retry
        // succeeds.
        p.transport.failing_commits.store(3, Ordering::SeqCst);

        assert_eq!(p.run(&session_id, vec![None]).await, Ok(()));
        assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn commit_that_still_fails_after_the_retry_gives_up() {
        let p = pair(Options::default());
        let (session_id, _) = p.started().await;
        p.transport.failing_commits.store(6, Ordering::SeqCst);

        let error = p.run(&session_id, vec![None]).await.unwrap_err();
        assert!(error.contains("not finalized"), "{error}");
        assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn lost_proof_response_cancels_the_session_on_both_sides() {
        let p = pair(Options::default());
        let (session_id, _) = p.started().await;
        p.transport
            .drop_proof_response
            .store(true, Ordering::SeqCst);

        let error = p.run(&session_id, vec![None]).await.unwrap_err();
        assert!(error.contains("did not answer"), "{error}");
        assert_eq!(p.initiator_state(&session_id), Cancelled);
        assert_eq!(p.acceptor_card().unwrap().state, Cancelled);
    }

    #[test]
    fn validate_pair_target_rejects_self_and_same_machine_but_allows_extension_and_remote() {
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::dto::sync::EndpointInfo;
        use crosspaste_core::platform::Platform;

        let make_peer = |app_instance_id: &str, device_id: &str, platform_name: &str| SyncInfo {
            app_info: AppInfo {
                app_instance_id: app_instance_id.into(),
                app_version: "3.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "user".into(),
                pairing_version: Some(PROTOCOL_VERSION),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: device_id.into(),
                device_name: "MacBook Pro".into(),
                platform: Platform {
                    name: platform_name.into(),
                    arch: "aarch64".into(),
                    bit_mode: 64,
                    version: "27.2.1".into(),
                },
                port: 13129,
                host_info_list: Vec::new(),
            },
        };

        assert!(
            validate_pair_target(
                "LOCAL-ID",
                "HW-UUID",
                &make_peer("local-id", "OTHER-HW", Platform::MACOS),
            )
            .is_err()
        );
        assert!(
            validate_pair_target(
                "LOCAL-ID",
                "HW-UUID",
                &make_peer("SECOND-INSTANCE", "hw-uuid", Platform::MACOS),
            )
            .is_err()
        );
        assert!(
            validate_pair_target(
                "LOCAL-ID",
                "HW-UUID",
                &make_peer("EXT-ID", "HW-UUID", Platform::CHROME_EXTENSION),
            )
            .is_ok()
        );
        assert!(
            validate_pair_target(
                "LOCAL-ID",
                "HW-UUID",
                &make_peer("REMOTE-ID", "REMOTE-HW", Platform::MACOS),
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn closed_input_cancels_the_session() {
        let p = pair(Options::default());
        let (session_id, _) = p.started().await;
        assert!(p.run(&session_id, vec![]).await.is_err());
        assert_eq!(p.acceptor_card().unwrap().state, Cancelled);
    }
}
