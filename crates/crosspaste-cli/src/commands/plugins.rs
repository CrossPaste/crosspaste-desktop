//! Local plugin management commands (`plugins list`, `plugins enable`, `plugins disable`,
//! `plugins restart`).

use std::io::{self, BufRead, Write};
use std::time::Duration;

use crosspaste_cli_protocol::api::{
    CliPluginActionResultDto, CliPluginDto, CliPluginEnableRequest, CliPluginListDto,
    PLUGIN_RUNTIME_SERVICE as RUNTIME_SERVICE, plugin_capability as capability,
};

use crate::terminal_text::terminal_safe;
use crate::transport::{CliClient, CliClientError};

use super::{
    CliRunContext, EXIT_ERROR, EXIT_OK, EXIT_USAGE, PluginsArgs, PluginsSubcommand, colorize,
    print_json, run_cli,
};

const PLUGINS_MIN_API_VERSION: i32 = 5;
/// Service plugins may take up to `MAX_SHUTDOWN_TIMEOUT_MS` (30s) plus pipe drain to stop cleanly.
const PLUGIN_RESTART_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClientPluginResolution {
    Found(usize),
    NotFound,
    Ambiguous(Vec<String>),
}

pub(super) async fn cmd_plugins(ctx: CliRunContext, args: PluginsArgs) -> u8 {
    match args.subcommand {
        None | Some(PluginsSubcommand::List) => cmd_plugins_list(ctx).await,
        Some(PluginsSubcommand::Enable { plugin, yes }) => {
            cmd_plugins_enable(ctx, plugin, yes).await
        }
        Some(PluginsSubcommand::Disable { plugin }) => cmd_plugins_disable(ctx, plugin).await,
        Some(PluginsSubcommand::Restart { plugin }) => cmd_plugins_restart(ctx, plugin).await,
    }
}

async fn cmd_plugins_list(ctx: CliRunContext) -> u8 {
    run_cli(ctx, false, |client| async move {
        if !ensure_plugins_api_supported(&client) {
            return Ok(EXIT_ERROR);
        }
        let list: CliPluginListDto = match client.get_json("/cli/plugins", None).await {
            Ok(list) => list,
            Err(err) => return handle_plugins_request_error(err),
        };
        if ctx.json {
            print_json(&list);
        } else {
            print_plugins_list(&list);
        }
        Ok(EXIT_OK)
    })
    .await
}

async fn cmd_plugins_enable(ctx: CliRunContext, target: String, yes: bool) -> u8 {
    run_cli(ctx, false, |client| {
        let target = target.clone();
        async move {
            if !ensure_plugins_api_supported(&client) {
                return Ok(EXIT_ERROR);
            }
            let list: CliPluginListDto = match client.get_json("/cli/plugins", None).await {
                Ok(list) => list,
                Err(err) => return handle_plugins_request_error(err),
            };

            let plugin = match resolve_client_plugin(&target, &list.plugins) {
                ClientPluginResolution::Found(idx) => &list.plugins[idx],
                ClientPluginResolution::NotFound => {
                    eprintln!(
                        "Error: plugin '{}' not found. Run 'crosspaste plugins list' to see installed plugins.",
                        terminal_safe(&target)
                    );
                    return Ok(EXIT_ERROR);
                }
                ClientPluginResolution::Ambiguous(candidates) => {
                    let safe: Vec<String> = candidates
                        .iter()
                        .map(|c| terminal_safe(c).into_owned())
                        .collect();
                    eprintln!(
                        "Error: '{}' matches multiple plugins: {}.",
                        terminal_safe(&target),
                        safe.join(", ")
                    );
                    return Ok(EXIT_USAGE);
                }
            };

            if let Some(problem) = &plugin.problem {
                eprintln!(
                    "Error: cannot enable '{}': {}.",
                    terminal_safe(plugin.id.as_deref().unwrap_or(&plugin.directory_name)),
                    terminal_safe(&problem.message)
                );
                return Ok(EXIT_ERROR);
            }

            let (Some(id), Some(version)) = (&plugin.id, &plugin.version) else {
                eprintln!(
                    "Error: plugin '{}' has no valid manifest and cannot be enabled.",
                    terminal_safe(&plugin.directory_name)
                );
                return Ok(EXIT_ERROR);
            };

            if plugin.enabled {
                let result = CliPluginActionResultDto {
                    plugin: plugin.clone(),
                    message: format!("Plugin '{}' ({id}) is already enabled.", plugin.name),
                };
                print_action_result(ctx, &result);
                warn_missing_requirements(ctx, &result.plugin);
                return Ok(EXIT_OK);
            }

            if !yes {
                print_enable_review(plugin);
                if !prompt_enable_approval() {
                    eprintln!("Cancelled; plugin was not enabled.");
                    return Ok(EXIT_ERROR);
                }
            }

            let request = CliPluginEnableRequest {
                id: id.clone(),
                version: version.clone(),
                runtime: plugin.runtime.clone(),
                paste_types: plugin.paste_types.clone(),
                hosts: plugin.hosts.clone(),
                capabilities: plugin.capabilities.clone(),
            };
            let body = serde_json::to_string(&request)
                .map_err(|e| CliClientError::Other(e.to_string()))?;
            let path = format!(
                "/cli/plugins/{}/enable",
                encode_path_segment(&plugin.directory_name)
            );
            let result: CliPluginActionResultDto = match client.post_json(&path, &body, None).await
            {
                Ok(result) => result,
                Err(err) => return handle_plugins_request_error(err),
            };
            print_action_result(ctx, &result);
            warn_missing_requirements(ctx, &result.plugin);
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn cmd_plugins_disable(ctx: CliRunContext, target: String) -> u8 {
    run_cli(ctx, false, |client| {
        let target = target.clone();
        async move {
            if !ensure_plugins_api_supported(&client) {
                return Ok(EXIT_ERROR);
            }
            let path = format!("/cli/plugins/{}/disable", encode_path_segment(&target));
            let result: CliPluginActionResultDto = match client.post_json(&path, "", None).await {
                Ok(result) => result,
                Err(err) => return handle_plugins_request_error(err),
            };
            print_action_result(ctx, &result);
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn cmd_plugins_restart(ctx: CliRunContext, target: String) -> u8 {
    run_cli(ctx, false, |client| {
        let target = target.clone();
        async move {
            if !ensure_plugins_api_supported(&client) {
                return Ok(EXIT_ERROR);
            }
            let path = format!("/cli/plugins/{}/restart", encode_path_segment(&target));
            let result: CliPluginActionResultDto = match client
                .post_json(&path, "", Some(PLUGIN_RESTART_TIMEOUT))
                .await
            {
                Ok(result) => result,
                Err(err) => return handle_plugins_request_error(err),
            };
            print_action_result(ctx, &result);
            Ok(EXIT_OK)
        }
    })
    .await
}

fn ensure_plugins_api_supported(client: &CliClient) -> bool {
    if client.endpoint().api_version < PLUGINS_MIN_API_VERSION {
        eprintln!(
            "Error: The running CrossPaste app is too old for this command; update it first."
        );
        false
    } else {
        true
    }
}

fn handle_plugins_request_error(err: CliClientError) -> Result<u8, CliClientError> {
    match err {
        CliClientError::Http {
            status: 404,
            has_server_message: false,
            ..
        } => {
            eprintln!(
                "Error: The running CrossPaste app is too old for this command; update it first."
            );
            Ok(EXIT_ERROR)
        }
        CliClientError::Http { message, .. } => {
            eprintln!("Error: {}", terminal_safe(&message));
            Ok(EXIT_ERROR)
        }
        other => Err(other),
    }
}

fn print_action_result(ctx: CliRunContext, result: &CliPluginActionResultDto) {
    if ctx.json {
        print_json(result);
    } else {
        println!("{}", terminal_safe(&result.message));
    }
}

fn warn_missing_requirements(ctx: CliRunContext, plugin: &CliPluginDto) {
    if !ctx.json && !plugin.missing_requirements.is_empty() {
        let missing: Vec<String> = plugin
            .missing_requirements
            .iter()
            .map(|r| terminal_safe(r).into_owned())
            .collect();
        eprintln!(
            "Warning: missing required executable(s) on PATH: {}. The plugin will not run until they are installed.",
            missing.join(", ")
        );
    }
}

fn resolve_client_plugin(target: &str, plugins: &[CliPluginDto]) -> ClientPluginResolution {
    if target.trim().is_empty() {
        return ClientPluginResolution::NotFound;
    }

    let is_duplicate = |p: &CliPluginDto| {
        p.problem
            .as_ref()
            .is_some_and(|prob| prob.code == "duplicate_id")
    };

    let exact_dir = plugins.iter().position(|p| p.directory_name == target);
    let exact_id = plugins
        .iter()
        .position(|p| !is_duplicate(p) && p.id.as_deref() == Some(target));

    match (exact_dir, exact_id) {
        (Some(d), Some(i)) if d == i => return ClientPluginResolution::Found(d),
        (Some(d), Some(i)) => {
            return ClientPluginResolution::Ambiguous(vec![
                client_candidate_label(&plugins[d]),
                client_candidate_label(&plugins[i]),
            ]);
        }
        (Some(d), None) => return ClientPluginResolution::Found(d),
        (None, Some(i)) => return ClientPluginResolution::Found(i),
        (None, None) => {}
    }

    let mut matches = Vec::new();
    for (idx, plugin) in plugins.iter().enumerate() {
        let dir_match = plugin.directory_name.eq_ignore_ascii_case(target);
        let id_match = !is_duplicate(plugin)
            && plugin
                .id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(target));
        if dir_match || id_match {
            matches.push(idx);
        }
    }

    match matches.len() {
        0 => ClientPluginResolution::NotFound,
        1 => ClientPluginResolution::Found(matches[0]),
        _ => ClientPluginResolution::Ambiguous(
            matches
                .into_iter()
                .map(|idx| client_candidate_label(&plugins[idx]))
                .collect(),
        ),
    }
}

fn client_candidate_label(plugin: &CliPluginDto) -> String {
    match &plugin.id {
        Some(id) => format!("{id} ({})", plugin.directory_name),
        None => plugin.directory_name.clone(),
    }
}

/// Percent-encodes a single URL path segment per RFC 3986 unreserved characters so spaces,
/// non-ASCII UTF-8 bytes, `#`, `%`, `+`, `?`, `/`, and dot-segments (`.` / `..`) round-trip safely
/// through Axum `Path`.
pub(crate) fn encode_path_segment(segment: &str) -> String {
    if segment == "." {
        return "%2E".to_owned();
    }
    if segment == ".." {
        return "%2E%2E".to_owned();
    }
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn describe_capability(cap: &str) -> Option<&'static str> {
    match cap {
        capability::DEVICES_READ => Some("Read paired devices and online status"),
        capability::PEER_PSK => Some("Derive peer-to-peer encryption keys with paired devices"),
        capability::CLIPBOARD_SYNC => Some(
            "Send clipboard sync hints, check target device online status, and request reconnects",
        ),
        _ => None,
    }
}

fn describe_permission_hint(hint: &str) -> &str {
    match hint {
        "macos_accessibility" => "Grant Accessibility permission in System Settings",
        "linux_input_group" => "Add your user to the input group and sign in again",
        "linux_uinput_access" => "Allow write access to /dev/uinput",
        other => other,
    }
}

fn format_plugin_state(plugin: &CliPluginDto) -> String {
    if plugin.problem.is_some() {
        let label = if plugin.enabled {
            "Enabled (unavailable)"
        } else if plugin.id.is_none() {
            "Unavailable"
        } else {
            "Disabled (unavailable)"
        };
        return colorize(label, "\x1b[31m");
    }

    if !plugin.enabled {
        return colorize("Disabled", "\x1b[90m");
    }

    if !plugin.missing_requirements.is_empty() {
        return colorize("Enabled (missing requirements)", "\x1b[33m");
    }

    if let Some(service) = &plugin.service {
        let (label, ansi) = match service.state.as_str() {
            "running" => ("Enabled · Running", "\x1b[32m"),
            "starting" => ("Enabled · Starting", "\x1b[33m"),
            "restarting" => ("Enabled · Restarting", "\x1b[33m"),
            "degraded" => ("Enabled · Degraded", "\x1b[33m"),
            "permissionRequired" => ("Enabled · Permission required", "\x1b[33m"),
            "crashed" => ("Enabled · Crashed", "\x1b[31m"),
            "stopped" => ("Enabled · Stopped", "\x1b[90m"),
            _ => ("Enabled", "\x1b[32m"),
        };
        let full = if service.restart_count > 0 {
            format!("{label} (restarts: {})", service.restart_count)
        } else {
            label.to_owned()
        };
        return colorize(&full, ansi);
    }

    colorize("Enabled", "\x1b[32m")
}

fn format_service_detail(plugin: &CliPluginDto) -> Option<String> {
    if !plugin.enabled {
        return None;
    }
    let service = plugin.service.as_ref()?;
    let status_msg = service
        .status_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hint = service
        .permission_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(describe_permission_hint);

    match (status_msg, hint) {
        (Some(msg), Some(hint)) if !msg.eq_ignore_ascii_case(hint) => {
            Some(format!("{msg} ({hint})"))
        }
        (Some(msg), _) => Some(msg.to_owned()),
        (None, Some(hint)) => Some(hint.to_owned()),
        (None, None) => None,
    }
}

fn print_plugins_list(list: &CliPluginListDto) {
    let dir = terminal_safe(&list.plugins_directory);
    if list.plugins.is_empty() {
        println!("No plugins installed.");
        println!("  Directory: {dir}");
        return;
    }

    println!("{} plugin(s) in {dir}:", list.plugins.len());
    println!();
    for plugin in &list.plugins {
        let name = terminal_safe(&plugin.name);
        let header = match &plugin.id {
            Some(id) if id != &plugin.name => {
                format!("{name} ({})", terminal_safe(id))
            }
            _ => name.into_owned(),
        };
        println!("  {header}");
        println!("    Directory:  {}", terminal_safe(&plugin.directory_name));
        if !plugin.runtime.is_empty() {
            println!("    Runtime:    {}", terminal_safe(&plugin.runtime));
        }
        if let Some(version) = &plugin.version {
            println!("    Version:    {}", terminal_safe(version));
        }
        println!("    State:      {}", format_plugin_state(plugin));
        if let Some(detail) = format_service_detail(plugin) {
            println!("    Detail:     {}", terminal_safe(&detail));
        }
        if plugin.enabled
            && let Some(service) = &plugin.service
            && service.state == "crashed"
            && let Some(last_line) = service
                .recent_stderr
                .iter()
                .rev()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
        {
            println!("    Last log:   {}", terminal_safe(last_line));
        }
        if let Some(problem) = &plugin.problem {
            println!(
                "    Problem:    {}",
                colorize(&terminal_safe(&problem.message), "\x1b[31m")
            );
        }
        if !plugin.missing_requirements.is_empty() {
            let reqs: Vec<String> = plugin
                .missing_requirements
                .iter()
                .map(|r| terminal_safe(r).into_owned())
                .collect();
            println!("    Missing:    {}", colorize(&reqs.join(", "), "\x1b[33m"));
        }
        if !plugin.paste_types.is_empty() {
            let types: Vec<String> = plugin
                .paste_types
                .iter()
                .map(|t| terminal_safe(t).into_owned())
                .collect();
            println!("    Types:      {}", types.join(", "));
        }
        if !plugin.capabilities.is_empty() {
            let caps: Vec<String> = plugin
                .capabilities
                .iter()
                .map(|c| terminal_safe(c).into_owned())
                .collect();
            println!("    Caps:       {}", caps.join(", "));
        }
        if !plugin.hosts.is_empty() {
            let hosts: Vec<String> = plugin
                .hosts
                .iter()
                .map(|h| terminal_safe(h).into_owned())
                .collect();
            println!("    Hosts:      {}", hosts.join(", "));
        }
        println!();
    }
}

fn print_enable_review(plugin: &CliPluginDto) {
    let name = terminal_safe(&plugin.name);
    let id = terminal_safe(plugin.id.as_deref().unwrap_or(&plugin.directory_name));
    let version = terminal_safe(plugin.version.as_deref().unwrap_or("unknown"));
    let is_service = plugin.runtime == RUNTIME_SERVICE;

    eprintln!("Enable {name} ({id} v{version})?");
    eprintln!();
    eprintln!(
        "  Directory:     {} ({})",
        terminal_safe(&plugin.directory_name),
        terminal_safe(&plugin.directory_path)
    );
    if is_service {
        eprintln!("  Runtime:       service (Background service)");
    } else {
        eprintln!("  Runtime:       {}", terminal_safe(&plugin.runtime));
    }
    if !plugin.paste_types.is_empty() {
        let types: Vec<String> = plugin
            .paste_types
            .iter()
            .map(|t| terminal_safe(t).into_owned())
            .collect();
        eprintln!("  Paste types:   {}", types.join(", "));
    }
    if is_service {
        if plugin.capabilities.is_empty() {
            eprintln!("  Capabilities:  (none)");
        } else {
            eprintln!("  Capabilities:");
            for cap in &plugin.capabilities {
                let safe_cap = terminal_safe(cap);
                match describe_capability(cap) {
                    Some(desc) => eprintln!("    - {safe_cap}: {desc}"),
                    None => eprintln!("    - {safe_cap}"),
                }
            }
        }
    }
    if plugin.hosts.is_empty() {
        eprintln!("  Network hosts: (none declared)");
    } else {
        let hosts: Vec<String> = plugin
            .hosts
            .iter()
            .map(|h| terminal_safe(h).into_owned())
            .collect();
        eprintln!("  Network hosts: {}", hosts.join(", "));
    }
    if !plugin.missing_requirements.is_empty() {
        let reqs: Vec<String> = plugin
            .missing_requirements
            .iter()
            .map(|r| terminal_safe(r).into_owned())
            .collect();
        eprintln!(
            "  Missing tools: {} (required on PATH to run)",
            reqs.join(", ")
        );
    }
    eprintln!();
    if is_service {
        eprintln!(
            "This plugin runs a background service on your computer while enabled and can access the CrossPaste capabilities listed above. Only enable plugins you trust."
        );
    } else {
        eprintln!(
            "This plugin runs a program on your computer and receives the full content of the items you run it on, which may include passwords or tokens. Only enable plugins you trust."
        );
    }
}

fn prompt_enable_approval() -> bool {
    let stdin = io::stdin();
    loop {
        eprint!("Approve and enable this plugin? [y/N]: ");
        let _ = io::stderr().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => return true,
                "" | "n" | "no" => return false,
                _ => eprintln!("Please answer y or n."),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_cli_protocol::api::{CliPluginProblemDto, CliServicePluginStateDto};

    use super::*;

    fn sample_plugin(dir: &str, id: Option<&str>, dup: bool) -> CliPluginDto {
        CliPluginDto {
            directory_name: dir.to_owned(),
            directory_path: format!("/tmp/plugins/{dir}"),
            id: id.map(str::to_owned),
            version: id.map(|_| "1.0.0".to_owned()),
            name: dir.to_owned(),
            runtime: RUNTIME_SERVICE.to_owned(),
            enabled: false,
            runnable: false,
            toggleable: !dup && id.is_some(),
            headless: true,
            paste_types: Vec::new(),
            hosts: Vec::new(),
            capabilities: Vec::new(),
            output: None,
            actions: Vec::new(),
            missing_requirements: Vec::new(),
            problem: dup.then(|| CliPluginProblemDto {
                code: "duplicate_id".to_owned(),
                detail: id.unwrap_or_default().to_owned(),
                message: "Duplicate".to_owned(),
            }),
            service: Some(CliServicePluginStateDto {
                state: "stopped".to_owned(),
                status_message: None,
                permission_hint: None,
                has_settings_ui: false,
                restart_count: 0,
                can_restart: false,
                recent_stderr: Vec::new(),
            }),
        }
    }

    #[test]
    fn encode_path_segment_encodes_spaces_reserved_dots_and_utf8() {
        assert_eq!(
            encode_path_segment("com.crosspaste.mouse"),
            "com.crosspaste.mouse"
        );
        assert_eq!(encode_path_segment("."), "%2E");
        assert_eq!(encode_path_segment(".."), "%2E%2E");
        assert_eq!(encode_path_segment("my plugin"), "my%20plugin");
        assert_eq!(encode_path_segment("a#b+c%d?e/f"), "a%23b%2Bc%25d%3Fe%2Ff");
        assert_eq!(encode_path_segment("插件"), "%E6%8F%92%E4%BB%B6");
    }

    #[test]
    fn resolve_client_plugin_prefers_canonical_over_duplicate_id() {
        let plugins = vec![
            sample_plugin("crosspaste-mouse", Some("com.crosspaste.mouse"), false),
            sample_plugin("mouse-copy", Some("com.crosspaste.mouse"), true),
        ];

        assert_eq!(
            resolve_client_plugin("com.crosspaste.mouse", &plugins),
            ClientPluginResolution::Found(0)
        );
        assert_eq!(
            resolve_client_plugin("crosspaste-mouse", &plugins),
            ClientPluginResolution::Found(0)
        );
        assert_eq!(
            resolve_client_plugin("mouse-copy", &plugins),
            ClientPluginResolution::Found(1)
        );
        assert_eq!(
            resolve_client_plugin("unknown", &plugins),
            ClientPluginResolution::NotFound
        );
    }

    #[test]
    fn format_service_detail_combines_message_and_permission_hint() {
        let mut p = sample_plugin("mouse", Some("com.crosspaste.mouse"), false);
        p.enabled = true;
        if let Some(svc) = &mut p.service {
            svc.state = "permissionRequired".to_owned();
            svc.permission_hint = Some("linux_input_group".to_owned());
        }
        assert_eq!(
            format_service_detail(&p).as_deref(),
            Some("Add your user to the input group and sign in again")
        );

        if let Some(svc) = &mut p.service {
            svc.status_message = Some("Cannot open /dev/uinput".to_owned());
            svc.permission_hint = Some("linux_uinput_access".to_owned());
        }
        assert_eq!(
            format_service_detail(&p).as_deref(),
            Some("Cannot open /dev/uinput (Allow write access to /dev/uinput)")
        );
    }
}
