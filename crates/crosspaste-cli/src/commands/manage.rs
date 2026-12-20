//! Status, version, tag, and configuration commands (`version`, `status`, `tags`, `config`).

use serde::Serialize;
use serde_json::{Map, Value};

use crosspaste_app::cli::api::{
    CLI_API_VERSION, CliConfigSetRequest, CliMessageDto, CliStatusDto, CliTagCreateRequest,
    CliTagDto,
};

use crate::discovery::{AppLiveness, CliConfigReader, probe_liveness};
use crate::transport::{CliClient, CliClientError};

use super::{
    CliRunContext, ConfigArgs, ConfigSubcommand, EXIT_APP_NOT_RUNNING, EXIT_ERROR, EXIT_OK,
    TagsArgs, TagsSubcommand, colorize, print_json, print_message, run_cli,
};

const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VersionInfo<'a> {
    cli_version: &'a str,
}

pub(super) fn cmd_version(ctx: CliRunContext) {
    if ctx.json {
        print_json(&VersionInfo {
            cli_version: CLI_VERSION,
        });
    } else {
        println!("CLI version:  {CLI_VERSION}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOutput {
    running: bool,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pasteboard_listening: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    paste_count: Option<i64>,
}

pub(super) async fn cmd_status(ctx: CliRunContext) -> u8 {
    let mut config_reader = match CliConfigReader::for_current_env() {
        Ok(r) => r,
        Err(err) => {
            eprintln!("Error: {err}");
            return EXIT_ERROR;
        }
    };
    match probe_liveness(&mut config_reader).await {
        AppLiveness::Running => {
            if config_reader.is_dev_endpoint_active() {
                eprintln!("Note: talking to a dev CrossPaste instance.");
            }
            let Some(ep) = config_reader.read_active_endpoint() else {
                return print_not_ready(ctx, "Not running", "not_running");
            };
            let client = CliClient::new(ep);
            if client.has_api_version_mismatch() {
                eprintln!(
                    "Warning: CLI API version {CLI_API_VERSION} does not match the running app's version {}; consider updating both.",
                    client.endpoint().api_version
                );
            }
            match client.get_json::<CliStatusDto>("/cli/status", None).await {
                Ok(status) => {
                    if ctx.json {
                        print_json(&StatusOutput {
                            running: true,
                            state: "running",
                            app_version: Some(status.app_version),
                            app_instance_id: Some(status.app_instance_id),
                            api_version: Some(status.api_version),
                            port: Some(status.port),
                            pasteboard_listening: Some(status.pasteboard_listening),
                            device_count: Some(status.device_count),
                            paste_count: Some(status.paste_count),
                        });
                    } else {
                        let listening = if status.pasteboard_listening {
                            "Active"
                        } else {
                            "Inactive"
                        };
                        let status_text = colorize("Running", "\x1b[32m");
                        println!("CrossPaste v{}", status.app_version);
                        println!("  Status:      {status_text}");
                        println!("  Port:        {}", status.port);
                        println!("  Pasteboard:  {listening}");
                        println!("  Devices:     {}", status.device_count);
                        println!("  Pastes:      {}", status.paste_count);
                        println!("  Instance:    {}", status.app_instance_id);
                    }
                    EXIT_OK
                }
                Err(CliClientError::AppNotRunning) => {
                    print_not_ready(ctx, "Not running", "not_running")
                }
                Err(err) => match probe_liveness(&mut config_reader).await {
                    AppLiveness::Running => {
                        eprintln!("Error: {err}");
                        EXIT_ERROR
                    }
                    AppLiveness::Starting => print_not_ready(ctx, "Starting", "starting"),
                    AppLiveness::NotRunning => print_not_ready(ctx, "Not running", "not_running"),
                },
            }
        }
        AppLiveness::Starting => print_not_ready(ctx, "Starting", "starting"),
        AppLiveness::NotRunning => print_not_ready(ctx, "Not running", "not_running"),
    }
}

fn print_not_ready(ctx: CliRunContext, label: &str, state: &'static str) -> u8 {
    if ctx.json {
        print_json(&StatusOutput {
            running: false,
            state,
            app_version: None,
            app_instance_id: None,
            api_version: None,
            port: None,
            pasteboard_listening: None,
            device_count: None,
            paste_count: None,
        });
    } else {
        let code = if state == "starting" {
            "\x1b[33m"
        } else {
            "\x1b[31m"
        };
        println!("CrossPaste");
        println!("  Status:      {}", colorize(label, code));
    }
    EXIT_APP_NOT_RUNNING
}

pub(super) async fn cmd_tags(ctx: CliRunContext, args: TagsArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let tags: Vec<CliTagDto> = client.get_json("/cli/tags", None).await?;
                if ctx.json {
                    print_json(&tags);
                } else if tags.is_empty() {
                    println!("No tags defined.");
                } else {
                    println!("{} tag(s):", tags.len());
                    println!();
                    for tag in &tags {
                        println!("  #{}  {}", tag.id, tag.name);
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(TagsSubcommand::Create { name }) => {
            run_cli(ctx, false, |client| {
                let name = name.clone();
                async move {
                    let body = serde_json::to_string(&CliTagCreateRequest { name })
                        .map_err(|e| CliClientError::Other(e.to_string()))?;
                    let tag: CliTagDto = client.post_json("/cli/tags", &body, None).await?;
                    if ctx.json {
                        print_json(&tag);
                    } else {
                        println!("Tag '{}' created (id={}).", tag.name, tag.id);
                    }
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(TagsSubcommand::Delete { id }) => {
            run_cli(ctx, false, |client| async move {
                let resp: CliMessageDto =
                    client.delete_json(&format!("/cli/tags/{id}"), None).await?;
                print_message(ctx, &resp);
                Ok(EXIT_OK)
            })
            .await
        }
    }
}

pub(super) async fn cmd_config(ctx: CliRunContext, args: ConfigArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let config: Map<String, Value> = client.get_json("/cli/config", None).await?;
                if ctx.json {
                    print_json(&config);
                } else {
                    println!("Configuration:");
                    println!();
                    let mut entries: Vec<(&String, &Value)> = config.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    let max_len = entries.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
                    for (k, v) in entries {
                        let rendered = match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        println!("  {k:<max_len$}  {rendered}");
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(ConfigSubcommand::Set { key, value }) => {
            run_cli(ctx, false, |client| {
                let key = key.clone();
                let value = value.clone();
                async move {
                    let body = serde_json::to_string(&CliConfigSetRequest { key, value })
                        .map_err(|e| CliClientError::Other(e.to_string()))?;
                    let resp: CliMessageDto = client.put_json("/cli/config", &body, None).await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
    }
}
