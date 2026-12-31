//! Device management and pairing commands (`devices`, `pair`, `token`).

use std::io::{self, BufRead, Write};
use std::time::Duration;

use crosspaste_cli_protocol::api::{
    CliDeviceAddRequest, CliDeviceAddResultDto, CliDeviceDto, CliMessageDto, CliNearbyDeviceDto,
    CliPairCancelRequest, CliPairInitiateRequest, CliPairSessionDto, CliPairSubmitRequest,
    CliPairSubmitResultDto, CliPairTokenDto,
};

use crate::format::{
    DeviceIdResolution, HiddenLineRead, read_line_no_echo, resolve_device_id,
    sanitize_terminal_text,
};
use crate::token::{StdTokenIo, TOKEN_POLL_INTERVAL, execute_token};
use crate::transport::{CliClient, CliClientError};

use super::{
    CliRunContext, DevicesArgs, DevicesSubcommand, EXIT_CANCELLED, EXIT_ERROR, EXIT_OK, EXIT_USAGE,
    TokenArgs, colorize, print_json, print_message, run_cli,
};

const ADD_DEVICE_TIMEOUT: Duration = Duration::from_secs(25);
const NEARBY_TIMEOUT: Duration = Duration::from_secs(20);
const INITIATE_TIMEOUT: Duration = Duration::from_secs(35);
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CODE_ATTEMPTS: usize = 5;
const MANUAL_ADDRESS_MIN_API_VERSION: i32 = 4;

#[derive(Debug, Clone)]
pub(super) enum PairTarget {
    Interactive,
    InstanceId(String),
    Address(String),
}

pub(super) async fn cmd_devices(ctx: CliRunContext, args: DevicesArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let devices: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
                if ctx.json {
                    print_json(&devices);
                } else if devices.is_empty() {
                    println!("No paired devices.");
                } else {
                    println!("{} device(s):", devices.len());
                    println!();
                    for device in &devices {
                        let name = device.note_name.as_deref().unwrap_or(&device.device_name);
                        let addr = device
                            .connect_host_address
                            .as_deref()
                            .map(|h| format!("{h}:{}", device.port))
                            .unwrap_or_else(|| "-".to_owned());
                        let mut perms = Vec::new();
                        if device.allow_send {
                            perms.push("send");
                        }
                        if device.allow_receive {
                            perms.push("recv");
                        }
                        println!("  {name}");
                        println!("    Platform:  {}", device.platform);
                        println!("    Version:   v{}", device.app_version);
                        println!(
                            "    State:     {}",
                            style_connect_state(device.connect_state)
                        );
                        println!("    Address:   {addr}");
                        println!("    Perms:     {}", perms.join(","));
                        println!();
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(DevicesSubcommand::Add { address }) => {
            run_cli(ctx, false, |client| {
                let address = address.clone();
                async move {
                    if client.endpoint().api_version < MANUAL_ADDRESS_MIN_API_VERSION {
                        eprintln!(
                            "Error: The running CrossPaste app is too old for this command; update it first."
                        );
                        return Ok(EXIT_ERROR);
                    }
                    let body = serde_json::to_string(&CliDeviceAddRequest { address })
                        .map_err(|e| CliClientError::Other(e.to_string()))?;
                    let result: CliDeviceAddResultDto = match client
                        .post_json("/cli/devices/add", &body, Some(ADD_DEVICE_TIMEOUT))
                        .await
                    {
                        Ok(result) => result,
                        Err(CliClientError::Http {
                            status: 404,
                            has_server_message: false,
                            ..
                        }) => {
                            eprintln!(
                                "Error: The running CrossPaste app is too old for this command; update it first."
                            );
                            return Ok(EXIT_ERROR);
                        }
                        Err(err) => return Err(err),
                    };
                    if ctx.json {
                        print_json(&result);
                    } else {
                        let name = sanitize_terminal_text(&result.device_name);
                        let id = sanitize_terminal_text(&result.app_instance_id);
                        let host = sanitize_terminal_text(&result.host);
                        let state = style_connect_state(result.connect_state);
                        if result.already_paired {
                            println!(
                                "Updated address for paired device '{name}' ({id}) at {host}:{} ({state}).",
                                result.port
                            );
                        } else {
                            println!("Added '{name}' ({id}) at {host}:{} ({state}).", result.port);
                            eprintln!("Run `crosspaste pair --target {id}` to complete pairing.");
                        }
                    }
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(DevicesSubcommand::Remove { device }) => {
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let paired: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
                    let ids: Vec<String> = paired.into_iter().map(|d| d.app_instance_id).collect();
                    let id = match resolve_or_report(&device, &ids, "paired device") {
                        Ok(id) => id,
                        Err(code) => return Ok(code),
                    };
                    let resp: CliMessageDto = client
                        .delete_json(&format!("/cli/devices/{id}"), None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(DevicesSubcommand::Block { device }) => {
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let nearby: Vec<CliNearbyDeviceDto> =
                        client.get_json("/cli/pair/nearby", None).await?;
                    let ids: Vec<String> = nearby.into_iter().map(|d| d.app_instance_id).collect();
                    let id = match resolve_or_report(&device, &ids, "nearby device") {
                        Ok(id) => id,
                        Err(code) => return Ok(code),
                    };
                    let resp: CliMessageDto = client
                        .post_json(&format!("/cli/devices/{id}/block"), "", None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(DevicesSubcommand::Unblock { device }) => {
            if device.trim().is_empty() {
                eprintln!("Error: device id must not be blank");
                return EXIT_USAGE;
            }
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let resp: CliMessageDto = client
                        .delete_json(&format!("/cli/devices/{device}/block"), None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
    }
}

fn resolve_or_report(input: &str, ids: &[String], kind: &str) -> Result<String, u8> {
    match resolve_device_id(input, ids) {
        DeviceIdResolution::Resolved(id) => Ok(id),
        DeviceIdResolution::NotFound => {
            eprintln!("Error: no {kind} matches '{input}'");
            Err(EXIT_USAGE)
        }
        DeviceIdResolution::Ambiguous(matches) => {
            eprintln!(
                "Error: '{input}' matches several devices: {}",
                matches.join(", ")
            );
            Err(EXIT_USAGE)
        }
    }
}

fn style_connect_state(state: i32) -> String {
    let (name, ansi) = match state {
        0 => ("Connected", "\x1b[32m"),
        1 => ("Connecting", "\x1b[33m"),
        2 => ("Disconnected", "\x1b[31m"),
        3 => ("Unmatched", "\x1b[31m"),
        4 => ("Unverified", "\x1b[31m"),
        5 => ("Incompatible", "\x1b[31m"),
        _ => ("Unknown", "\x1b[31m"),
    };
    colorize(name, ansi)
}

pub(super) async fn cmd_pair(ctx: CliRunContext, target: PairTarget) -> u8 {
    run_cli(ctx, false, |client| {
        let target = target.clone();
        async move {
            let (init_request, by_address) = match target {
                PairTarget::Address(address) => {
                    if client.endpoint().api_version < MANUAL_ADDRESS_MIN_API_VERSION {
                        eprintln!(
                            "Error: The running CrossPaste app is too old for pairing by address; update it first."
                        );
                        return Ok(EXIT_ERROR);
                    }
                    (
                        CliPairInitiateRequest {
                            app_instance_id: None,
                            address: Some(address),
                        },
                        true,
                    )
                }
                PairTarget::InstanceId(id) => (
                    CliPairInitiateRequest {
                        app_instance_id: Some(id),
                        address: None,
                    },
                    false,
                ),
                PairTarget::Interactive => match select_pair_device(&client).await? {
                    Some(id) => (
                        CliPairInitiateRequest {
                            app_instance_id: Some(id),
                            address: None,
                        },
                        false,
                    ),
                    None => return Ok(EXIT_ERROR),
                },
            };

            eprintln!("Contacting the device...");
            let init_body = serde_json::to_string(&init_request)
                .map_err(|e| CliClientError::Other(e.to_string()))?;
            let session: CliPairSessionDto = match client
                .post_json("/cli/pair/initiate", &init_body, Some(INITIATE_TIMEOUT))
                .await
            {
                Ok(session) => session,
                Err(CliClientError::Http {
                    status: 400 | 404 | 422,
                    has_server_message: false,
                    ..
                }) if by_address => {
                    eprintln!(
                        "Error: The running CrossPaste app is too old for pairing by address; update it first."
                    );
                    return Ok(EXIT_ERROR);
                }
                Err(err) => return Err(err),
            };

            let code_label = if session.credential_type == "V3_PIN" {
                "PIN"
            } else {
                "code"
            };
            eprintln!();
            eprintln!(
                "'{}' now shows a 6-digit {code_label}. Confirm on that device if prompted.",
                sanitize_terminal_text(&session.device_name)
            );
            if let Some(fp) = &session.peer_fingerprint
                && !fp.is_empty()
            {
                eprintln!("Peer key fingerprint: {fp}");
            }

            let mut paired = false;
            let mut interrupted = false;
            let mut attempts = 0usize;
            while attempts < MAX_CODE_ATTEMPTS {
                eprint!("Enter the {code_label} (input hidden, q to cancel): ");
                let _ = io::stderr().flush();
                let input = read_line_no_echo();
                eprintln!();
                let raw = match input {
                    HiddenLineRead::Line(raw) => raw,
                    HiddenLineRead::Interrupted => {
                        interrupted = true;
                        eprintln!("Pairing cancelled.");
                        break;
                    }
                    HiddenLineRead::EofOrError => {
                        eprintln!("Pairing cancelled.");
                        break;
                    }
                };
                let trimmed = raw.trim();
                if trimmed.eq_ignore_ascii_case("q") {
                    eprintln!("Pairing cancelled.");
                    break;
                }
                if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    eprintln!("The {code_label} must be exactly 6 digits.");
                    continue;
                }
                attempts += 1;
                let submit_body = serde_json::to_string(&CliPairSubmitRequest {
                    session_id: session.session_id.clone(),
                    code: trimmed.to_owned(),
                })
                .map_err(|e| CliClientError::Other(e.to_string()))?;
                let result: CliPairSubmitResultDto = client
                    .post_json("/cli/pair/submit", &submit_body, Some(SUBMIT_TIMEOUT))
                    .await?;
                if result.paired {
                    if ctx.json {
                        print_json(&result);
                    } else {
                        println!("{}", sanitize_terminal_text(&result.message));
                    }
                    paired = true;
                    break;
                }
                eprintln!("{}", sanitize_terminal_text(&result.message));
                if !result.retryable {
                    break;
                }
            }

            if !paired {
                if attempts >= MAX_CODE_ATTEMPTS {
                    eprintln!("Error: Too many failed attempts.");
                }
                if let Ok(cancel_body) = serde_json::to_string(&CliPairCancelRequest {
                    session_id: session.session_id,
                }) {
                    let _ = client
                        .post_json::<CliMessageDto>("/cli/pair/cancel", &cancel_body, None)
                        .await;
                }
                return Ok(if interrupted {
                    EXIT_CANCELLED
                } else {
                    EXIT_ERROR
                });
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

struct PairCandidate {
    app_instance_id: String,
    display_name: String,
    platform: String,
    app_version: String,
    unsupported: bool,
}

async fn select_pair_device(client: &CliClient) -> Result<Option<String>, CliClientError> {
    eprintln!("Searching for nearby devices...");
    let nearby: Vec<CliNearbyDeviceDto> = client
        .get_json("/cli/pair/nearby?refresh=true", Some(NEARBY_TIMEOUT))
        .await?;
    let devices: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
    let mut candidates: Vec<PairCandidate> = nearby
        .iter()
        .map(|d| PairCandidate {
            app_instance_id: d.app_instance_id.clone(),
            display_name: d.device_name.clone(),
            platform: d.platform.clone(),
            app_version: d.app_version.clone(),
            unsupported: d.credential_type == "QR_BEARER_TOKEN",
        })
        .collect();
    for dev in devices {
        if dev.connect_state == 4
            && !nearby
                .iter()
                .any(|n| n.app_instance_id == dev.app_instance_id)
        {
            candidates.push(PairCandidate {
                app_instance_id: dev.app_instance_id,
                display_name: dev.note_name.unwrap_or(dev.device_name),
                platform: dev.platform,
                app_version: dev.app_version,
                unsupported: false,
            });
        }
    }

    if candidates.is_empty() {
        eprintln!(
            "Error: No devices available for pairing. Make sure CrossPaste is running on the other device and both are on the same network, or specify an address directly with 'crosspaste pair --address <host[:port]>'."
        );
        return Ok(None);
    }

    eprintln!();
    for (idx, c) in candidates.iter().enumerate() {
        let marker = if c.unsupported {
            " (app too old for CLI pairing)"
        } else {
            ""
        };
        eprintln!(
            "  {}. {} ({} v{}){marker}",
            idx + 1,
            sanitize_terminal_text(&c.display_name),
            c.platform,
            c.app_version
        );
    }
    eprintln!();

    let stdin = io::stdin();
    loop {
        eprint!("Select a device [1-{}], or q to cancel: ", candidates.len());
        let _ = io::stderr().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return Ok(None),
            Ok(_) => {
                let answer = line.trim();
                if answer.eq_ignore_ascii_case("q") {
                    return Ok(None);
                }
                if let Ok(index) = answer.parse::<usize>()
                    && (1..=candidates.len()).contains(&index)
                {
                    return Ok(Some(candidates[index - 1].app_instance_id.clone()));
                }
                eprintln!("Please enter a number between 1 and {}.", candidates.len());
            }
        }
    }
}

pub(super) async fn cmd_token(ctx: CliRunContext, args: TokenArgs) -> u8 {
    // Fix the wall-clock deadline before `run_cli` so a restart retry shares the same budget.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
    run_cli(ctx, false, |client| async move {
        let mut io = StdTokenIo;
        execute_token(
            args.wait,
            args.timeout,
            deadline,
            ctx.json,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |arm| {
                let client = client.clone();
                let path = arm.request_path();
                // In --wait mode let the shared wall-clock `deadline` in `execute_token` govern
                // timeout rather than cutting off slow requests at the 5s transport default; add
                // a small margin so the outer deadline always wins cleanly and falls through to
                // the empty snapshot instead of surfacing a transport timeout error.
                let request_timeout = args.wait.then(|| {
                    deadline
                        .saturating_duration_since(tokio::time::Instant::now())
                        .saturating_add(Duration::from_secs(1))
                });
                async move {
                    client
                        .get_json::<CliPairTokenDto>(&path, request_timeout)
                        .await
                }
            },
        )
        .await
    })
    .await
}
