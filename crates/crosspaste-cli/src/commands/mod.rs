//! Command-line parser and executors for the `crosspaste` CLI (1:1 port of Kotlin `:cli`).

mod clipboard;
mod devices;
mod direct;
mod manage;
mod plugins;

use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use serde::Serialize;

use crosspaste_cli_protocol::api::{CLI_API_VERSION, CliMessageDto};
use crosspaste_cli_protocol::manual_add::parse_manual_address;
use crosspaste_cli_protocol::paths::{USER_DATA_DIR_ENV, user_data_dir_override};

use crate::discovery::{
    AppLiveness, CliConfigReader, is_gui_environment, launch_app, probe_liveness,
    wait_for_app_ready,
};
use crate::transport::{CliClient, CliClientError};

use clipboard::{cmd_copy, cmd_delete, cmd_edit, cmd_history, cmd_paste, cmd_pick, cmd_watch};
use devices::{PairTarget, cmd_devices, cmd_pair, cmd_token};
use direct::{run_direct_send_file, run_headless};
use manage::{cmd_config, cmd_status, cmd_tags, cmd_version};
use plugins::cmd_plugins;

pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_APP_NOT_RUNNING: u8 = 3;
pub const EXIT_CANCELLED: u8 = 130;

const RETRY_BUDGET_RESET_THRESHOLD: Duration = Duration::from_secs(30);

#[derive(Parser, Debug)]
#[command(
    name = "crosspaste",
    about = "CrossPaste CLI - interact with your local CrossPaste application. When input is piped and no command is given, behaves as `copy`: `git log | crosspaste` copies the log.",
    after_help = "Command aliases: c = copy, p = paste, h = history.\n\nExit codes: 0 success, 1 error, 2 usage error, 3 CrossPaste not running."
)]
pub struct RootCli {
    /// Output in JSON format for machine consumption
    #[arg(long, global = true)]
    pub json: bool,

    /// Automatically start CrossPaste if it is not running
    #[arg(long, global = true, conflicts_with = "no_start")]
    pub start: bool,

    /// Never start CrossPaste automatically if it is not running
    #[arg(long = "no-start", global = true, conflicts_with = "start")]
    pub no_start: bool,

    /// Run the CrossPaste headless sync daemon in the foreground
    #[arg(long)]
    pub headless: bool,

    /// Generate a shell completion script and exit (matches Kotlin Clikt `completionOption`)
    #[arg(
        long = "generate-completion",
        value_name = "SHELL",
        value_enum,
        ignore_case = true
    )]
    pub generate_completion: Option<CompletionShell>,

    #[command(subcommand)]
    pub command: Option<CliSubcommand>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
}

impl From<CompletionShell> for Shell {
    fn from(shell: CompletionShell) -> Self {
        match shell {
            CompletionShell::Bash => Self::Bash,
            CompletionShell::Zsh => Self::Zsh,
            CompletionShell::Fish => Self::Fish,
            CompletionShell::Powershell => Self::PowerShell,
            CompletionShell::Elvish => Self::Elvish,
        }
    }
}

/// Writes the shell completion script for `crosspaste` into `writer`.
pub fn write_completion_script(shell: CompletionShell, writer: &mut dyn Write) {
    let mut cmd = RootCli::command();
    clap_complete::generate(Shell::from(shell), &mut cmd, "crosspaste", writer);
}

impl RootCli {
    fn auto_start(&self) -> Option<bool> {
        if self.start {
            Some(true)
        } else if self.no_start {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum CliSubcommand {
    /// Show the status of the CrossPaste application (never starts it; exit code 3 when not running)
    Status,
    /// Copy text via CrossPaste: stores it in history and syncs it to your devices (reads stdin when piped)
    #[command(alias = "c")]
    Copy(CopyArgs),
    /// Show the most recent paste, or a specific paste by ID
    #[command(alias = "p")]
    Paste(PasteArgs),
    /// List or search paste history
    #[command(alias = "h")]
    History(HistoryArgs),
    /// Interactively search paste history and copy the selected paste
    Pick(PickArgs),
    /// Stream new pastes as they arrive, including entries synced from other devices
    Watch(WatchArgs),
    /// Edit a paste in $EDITOR and update it in place (omit ID for the most recent)
    Edit(EditArgs),
    /// Delete a paste by ID
    Delete(DeleteArgs),
    /// List paired devices, or add / remove / block one
    Devices(DevicesArgs),
    /// Pair with a nearby device or a manual `<host>[:port]` address
    Pair(PairArgs),
    /// Show the pairing code when another device is pairing with this one
    Token(TokenArgs),
    /// View or update configuration
    Config(ConfigArgs),
    /// Manage paste tags
    Tags(TagsArgs),
    /// Manage local process and service plugins (list, enable, disable, restart)
    Plugins(PluginsArgs),
    /// Show CLI version
    Version,
    /// Send an existing local file or image paste directly to a connected peer
    #[command(name = "send-file", hide = true)]
    SendFile(SendFileArgs),
}

#[derive(Args, Debug)]
pub struct CopyArgs {
    /// Text to copy (omit to read piped stdin, e.g. `git log | crosspaste copy`)
    pub text: Option<String>,
}

#[derive(Args, Debug)]
pub struct PasteArgs {
    /// Paste ID to show (omit for most recent)
    pub id: Option<i64>,

    /// Print only the paste content, exactly as stored (image pastes dump the image bytes)
    #[arg(long, short = 'r')]
    pub raw: bool,

    /// Print only the plain-text summary of the paste content
    #[arg(long, short = 's')]
    pub summary: bool,

    /// With --raw or --summary: do not append a trailing newline
    #[arg(long = "no-newline")]
    pub no_newline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ListFormat {
    Table,
    Json,
    Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SortOrder {
    Newest,
    Oldest,
}

impl SortOrder {
    fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
        }
    }
}

#[derive(Args, Debug)]
pub struct HistoryArgs {
    /// Search words; without them the newest pastes are listed
    pub query: Vec<String>,

    /// Number of items to show
    #[arg(long, short = 'n', default_value_t = 20)]
    pub limit: i64,

    /// Filter by type (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Filter by tag name
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Sort by creation time: newest (default) or oldest first
    #[arg(long, short = 's', value_enum)]
    pub sort: Option<SortOrder>,

    /// Output format: table (default), json, or id
    #[arg(long, value_enum)]
    pub format: Option<ListFormat>,
}

#[derive(Args, Debug)]
pub struct PickArgs {
    /// Initial search words (same as typing them in the picker)
    pub query: Vec<String>,

    /// Size of the fetched history window
    #[arg(long, short = 'n', default_value_t = 100)]
    pub limit: i64,

    /// Initial type filter (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Initial tag filter
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Sort by creation time: newest (default) or oldest first
    #[arg(long, short = 's', value_enum)]
    pub sort: Option<SortOrder>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WatchFormat {
    Line,
    Json,
    Id,
}

#[derive(Args, Debug)]
pub struct WatchArgs {
    /// Only stream these types (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Only stream pastes carrying this tag
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Output format: line (default), json, or id
    #[arg(long, value_enum)]
    pub format: Option<WatchFormat>,
}

#[derive(Args, Debug)]
pub struct EditArgs {
    /// Paste ID to edit (omit for most recent)
    pub id: Option<i64>,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    /// Paste ID to delete
    pub id: i64,
}

#[derive(Args, Debug)]
pub struct DevicesArgs {
    #[command(subcommand)]
    pub subcommand: Option<DevicesSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum DevicesSubcommand {
    /// Manually add or refresh a device by `<host>[:port]` (default port 13129)
    Add {
        /// Target device address as `<host>[:port]` (IPv4 or hostname; port defaults to 13129)
        #[arg(value_name = "HOST[:PORT]")]
        address: String,
    },
    /// Unpair a device (it stops syncing until paired again)
    Remove {
        /// App instance id of a paired device; a unique prefix is enough
        device: String,
    },
    /// Hide a nearby unpaired device from discovery
    Block {
        /// App instance id of a nearby device; a unique prefix is enough
        device: String,
    },
    /// Let a blocked device show up in discovery again
    Unblock {
        /// App instance id of the blocked device
        device: String,
    },
}

#[derive(Args, Debug)]
pub struct PairArgs {
    /// App instance id of the device to pair with (skips the interactive device list)
    #[arg(long, conflicts_with_all = ["address", "address_pos"])]
    pub target: Option<String>,

    /// Manually connect to a device by `<host>[:port]` (IPv4 or hostname; port defaults to 13129)
    #[arg(long, value_name = "HOST[:PORT]", conflicts_with_all = ["target", "address_pos"])]
    pub address: Option<String>,

    /// Target device address as `<host>[:port]` (shorthand for `--address`)
    #[arg(value_name = "HOST[:PORT]", conflicts_with_all = ["target", "address"])]
    pub address_pos: Option<String>,
}

#[derive(Args, Debug)]
pub struct TokenArgs {
    /// Wait for a pairing request to arrive instead of failing when there is none, and accept v3 pairing while waiting
    #[arg(long)]
    pub wait: bool,

    /// How long --wait waits, in seconds
    #[arg(long, default_value_t = 600)]
    pub timeout: u64,
}

#[derive(Args, Debug)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub subcommand: Option<ConfigSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum ConfigSubcommand {
    /// Set a configuration value
    Set {
        /// Configuration key
        key: String,
        /// New value
        value: String,
    },
}

#[derive(Args, Debug)]
pub struct TagsArgs {
    #[command(subcommand)]
    pub subcommand: Option<TagsSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum TagsSubcommand {
    /// Create a new tag
    Create {
        /// Tag name
        name: String,
    },
    /// Delete a tag
    Delete {
        /// Tag ID to delete
        id: i64,
    },
}

#[derive(Args, Debug)]
pub struct PluginsArgs {
    #[command(subcommand)]
    pub subcommand: Option<PluginsSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum PluginsSubcommand {
    /// List installed plugins and their status (default when no subcommand is given)
    List,
    /// Review permissions and enable a plugin
    Enable {
        /// Plugin id or directory name
        plugin: String,
        /// Skip the interactive confirmation prompt (for non-interactive scripts)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Disable an enabled plugin (stops running service plugins)
    Disable {
        /// Plugin id or directory name
        plugin: String,
    },
    /// Restart an enabled service plugin
    Restart {
        /// Plugin id or directory name
        plugin: String,
    },
}

#[derive(Args, Debug)]
pub struct SendFileArgs {
    pub paste_id: i64,
    pub peer_id: String,
}

#[derive(Clone, Copy)]
pub(super) struct CliRunContext {
    pub(super) json: bool,
    auto_start: Option<bool>,
}

/// Entry point invoked by `crates/crosspaste-cli/src/main.rs`.
pub fn run_from_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let parsed = match RootCli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.use_stderr() {
                EXIT_USAGE
            } else {
                EXIT_OK
            };
            let _ = err.print();
            return ExitCode::from(code);
        }
    };

    if let Some(shell) = parsed.generate_completion {
        let mut buf = Vec::new();
        write_completion_script(shell, &mut buf);
        let mut stdout = io::stdout().lock();
        if let Err(err) = stdout.write_all(&buf)
            && err.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("Error: failed to write shell completion script: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
        return ExitCode::from(EXIT_OK);
    }

    if parsed.headless {
        return run_headless();
    }

    let ctx = CliRunContext {
        json: parsed.json,
        auto_start: parsed.auto_start(),
    };

    match parsed.command {
        None => {
            if io::stdin().is_terminal() {
                eprintln!("Error: missing command (pipe input via stdin to copy it without one)");
                return ExitCode::from(EXIT_USAGE);
            }
            let content = match read_piped_stdin() {
                Ok(text) => text,
                Err(code) => return ExitCode::from(code),
            };
            run_with_runtime(|rt| rt.block_on(cmd_copy(ctx, content)))
        }
        Some(CliSubcommand::Version) => {
            cmd_version(ctx);
            ExitCode::from(EXIT_OK)
        }
        Some(CliSubcommand::Status) => run_with_runtime(|rt| rt.block_on(cmd_status(ctx))),
        Some(CliSubcommand::Copy(args)) => {
            let content = match args.text {
                Some(text) => text,
                None => {
                    if io::stdin().is_terminal() {
                        eprintln!("Error: provide text as an argument, or pipe it via stdin");
                        return ExitCode::from(EXIT_USAGE);
                    }
                    match read_piped_stdin() {
                        Ok(text) => text,
                        Err(code) => return ExitCode::from(code),
                    }
                }
            };
            run_with_runtime(|rt| rt.block_on(cmd_copy(ctx, content)))
        }
        Some(CliSubcommand::Paste(args)) => {
            if args.raw && args.summary {
                eprintln!("Error: --raw and --summary are mutually exclusive");
                return ExitCode::from(EXIT_USAGE);
            }
            if args.no_newline && !args.raw && !args.summary {
                eprintln!("Error: --no-newline requires --raw or --summary");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_paste(ctx, args)))
        }
        Some(CliSubcommand::History(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_history(ctx, args)))
        }
        Some(CliSubcommand::Pick(args)) => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                eprintln!(
                    "Error: pick requires an interactive terminal; for pipes use: crosspaste history --format id | fzf"
                );
                return ExitCode::from(EXIT_USAGE);
            }
            if args.limit < 1 {
                eprintln!("Error: --limit must be at least 1");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_multi_thread_runtime(|rt| rt.block_on(cmd_pick(ctx, args)))
        }
        Some(CliSubcommand::Watch(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_watch(ctx, args)))
        }
        Some(CliSubcommand::Edit(args)) => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                eprintln!("Error: edit requires an interactive terminal");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_edit(ctx, args.id)))
        }
        Some(CliSubcommand::Delete(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_delete(ctx, args.id)))
        }
        Some(CliSubcommand::Devices(args)) => {
            if let Some(DevicesSubcommand::Add { address }) = &args.subcommand
                && let Err(err) = parse_manual_address(address)
            {
                eprintln!("Error: {err}");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_devices(ctx, args)))
        }
        Some(CliSubcommand::Tags(args)) => run_with_runtime(|rt| rt.block_on(cmd_tags(ctx, args))),
        Some(CliSubcommand::Plugins(args)) => {
            match &args.subcommand {
                Some(PluginsSubcommand::Enable { plugin, yes }) => {
                    if plugin.trim().is_empty() {
                        eprintln!("Error: plugin id or directory name must not be blank");
                        return ExitCode::from(EXIT_USAGE);
                    }
                    if !*yes && !io::stdin().is_terminal() {
                        eprintln!(
                            "Error: enabling a plugin requires an interactive terminal to review its permissions; re-run in a terminal, or pass --yes after inspecting it with 'crosspaste plugins list'."
                        );
                        return ExitCode::from(EXIT_USAGE);
                    }
                }
                Some(
                    PluginsSubcommand::Disable { plugin } | PluginsSubcommand::Restart { plugin },
                ) => {
                    if plugin.trim().is_empty() {
                        eprintln!("Error: plugin id or directory name must not be blank");
                        return ExitCode::from(EXIT_USAGE);
                    }
                }
                None | Some(PluginsSubcommand::List) => {}
            }
            run_with_runtime(|rt| rt.block_on(cmd_plugins(ctx, args)))
        }
        Some(CliSubcommand::Config(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_config(ctx, args)))
        }
        Some(CliSubcommand::Pair(args)) => {
            let pair_target = if let Some(addr) = args.address.or(args.address_pos) {
                if let Err(err) = parse_manual_address(&addr) {
                    eprintln!("Error: {err}");
                    return ExitCode::from(EXIT_USAGE);
                }
                PairTarget::Address(addr)
            } else if let Some(id) = args.target {
                if id.trim().is_empty() {
                    eprintln!("Error: --target must not be blank");
                    return ExitCode::from(EXIT_USAGE);
                }
                PairTarget::InstanceId(id)
            } else {
                PairTarget::Interactive
            };
            if !io::stdin().is_terminal() {
                eprintln!(
                    "Error: pair requires an interactive terminal: the pairing code shown on the target device has to be typed in."
                );
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_pair(ctx, pair_target)))
        }
        Some(CliSubcommand::Token(args)) => {
            if args.timeout == 0 {
                eprintln!("Error: --timeout must be at least 1");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_token(ctx, args)))
        }
        Some(CliSubcommand::SendFile(args)) => run_direct_send_file(args),
    }
}

fn run_with_runtime<F>(f: F) -> ExitCode
where
    F: FnOnce(&tokio::runtime::Runtime) -> u8,
{
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to initialize async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    ExitCode::from(f(&runtime))
}

fn run_with_multi_thread_runtime<F>(f: F) -> ExitCode
where
    F: FnOnce(&tokio::runtime::Runtime) -> u8,
{
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to initialize async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    ExitCode::from(f(&runtime))
}

fn read_piped_stdin() -> Result<String, u8> {
    let mut buf = Vec::new();
    if let Err(err) = io::stdin().read_to_end(&mut buf) {
        eprintln!("Error: failed to read stdin: {err}");
        return Err(EXIT_ERROR);
    }
    if buf.is_empty() {
        eprintln!("Error: stdin was empty; nothing to copy");
        return Err(EXIT_USAGE);
    }
    String::from_utf8(buf).map_err(|_| {
        eprintln!("Error: stdin is not valid UTF-8 text");
        EXIT_ERROR
    })
}

pub(super) fn print_json<T: Serialize>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("Error: failed to format JSON output: {err}"),
    }
}

pub(super) fn print_message(ctx: CliRunContext, response: &CliMessageDto) {
    if ctx.json {
        print_json(response);
    } else {
        println!("{}", response.message);
    }
}

/// Runs an operation with a connected [`CliClient`], executing the D5 liveness check, optional
/// auto-start, dev-endpoint note, API-version mismatch warning, and single retry on restart
/// (or time-aware persistent retry when `persistent_reconnect == true`).
pub(super) async fn run_cli<F, Fut>(ctx: CliRunContext, persistent_reconnect: bool, mut op: F) -> u8
where
    F: FnMut(CliClient) -> Fut,
    Fut: std::future::Future<Output = Result<u8, CliClientError>>,
{
    let mut config_reader = match CliConfigReader::for_current_env() {
        Ok(reader) => reader,
        Err(err) => {
            eprintln!("Error: {err}");
            return EXIT_ERROR;
        }
    };

    if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
        return code;
    }

    let mut retried_after_restart = false;
    let mut version_warning_shown = false;
    let mut dev_notice_shown = false;

    loop {
        if !dev_notice_shown && config_reader.is_dev_endpoint_active() {
            eprintln!("Note: talking to a dev CrossPaste instance.");
            dev_notice_shown = true;
        }
        let Some(endpoint) = config_reader.read_active_endpoint() else {
            if retried_after_restart {
                eprintln!("Error: CrossPaste is not running. Please start the application first.");
                return EXIT_APP_NOT_RUNNING;
            }
            retried_after_restart = true;
            if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
                return code;
            }
            continue;
        };

        let client = CliClient::new(endpoint);
        if !version_warning_shown && client.has_api_version_mismatch() {
            eprintln!(
                "Warning: CLI API version {CLI_API_VERSION} does not match the running app's version {}; consider updating both.",
                client.endpoint().api_version
            );
            version_warning_shown = true;
        }

        let attempt_start = Instant::now();
        match op(client).await {
            Ok(code) => return code,
            Err(CliClientError::AppNotRunning) => {
                if persistent_reconnect && attempt_start.elapsed() >= RETRY_BUDGET_RESET_THRESHOLD {
                    retried_after_restart = false;
                }
                if retried_after_restart {
                    eprintln!(
                        "Error: CrossPaste is not running. Please start the application first."
                    );
                    return EXIT_APP_NOT_RUNNING;
                }
                retried_after_restart = true;
                if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
                    return code;
                }
            }
            Err(err) => {
                eprintln!("Error: {err}");
                return EXIT_ERROR;
            }
        }
    }
}

async fn ensure_app_running(
    ctx: CliRunContext,
    config_reader: &mut CliConfigReader,
) -> Result<(), u8> {
    match probe_liveness(config_reader).await {
        AppLiveness::Running => Ok(()),
        AppLiveness::Starting => {
            eprintln!("CrossPaste is starting; waiting for it to become ready...");
            if wait_for_app_ready(config_reader).await {
                Ok(())
            } else {
                eprintln!(
                    "Error: Timed out waiting for CrossPaste to become ready. Please check the application manually."
                );
                Err(EXIT_ERROR)
            }
        }
        AppLiveness::NotRunning => start_app(ctx, config_reader).await,
    }
}

async fn start_app(ctx: CliRunContext, config_reader: &mut CliConfigReader) -> Result<(), u8> {
    if let Some(override_dir) = user_data_dir_override() {
        eprintln!(
            "Error: CrossPaste is not running at {} (set via {USER_DATA_DIR_ENV}). Start that instance yourself.",
            override_dir.display()
        );
        return Err(EXIT_APP_NOT_RUNNING);
    }

    let gui = is_gui_environment();
    if !consent_to_start(ctx, !gui) {
        return Err(EXIT_APP_NOT_RUNNING);
    }

    eprintln!("Starting CrossPaste...");
    if !launch_app(gui) {
        eprintln!("Error: Failed to launch CrossPaste. Please start the application manually.");
        return Err(EXIT_ERROR);
    }
    if !wait_for_app_ready(config_reader).await {
        eprintln!(
            "Error: Timed out waiting for CrossPaste to become ready. Please check the application manually."
        );
        return Err(EXIT_ERROR);
    }
    Ok(())
}

fn consent_to_start(ctx: CliRunContext, headless: bool) -> bool {
    match ctx.auto_start {
        Some(true) => true,
        Some(false) => {
            eprintln!("Error: CrossPaste is not running.");
            false
        }
        None => {
            if io::stdin().is_terminal() {
                let prompt = if headless {
                    "CrossPaste is not running. Start the headless daemon now? [Y/n]: "
                } else {
                    "CrossPaste is not running. Start it now? [Y/n]: "
                };
                let stdin = io::stdin();
                loop {
                    eprint!("{prompt}");
                    let _ = io::stderr().flush();
                    let mut line = String::new();
                    match stdin.lock().read_line(&mut line) {
                        Ok(0) | Err(_) => return false,
                        Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
                            "" | "y" | "yes" => return true,
                            "n" | "no" => {
                                eprintln!("Error: CrossPaste is not running.");
                                return false;
                            }
                            _ => eprintln!("Please answer y or n."),
                        },
                    }
                }
            } else {
                eprintln!(
                    "Error: CrossPaste is not running. Use 'crosspaste --start <command>' to launch it automatically."
                );
                false
            }
        }
    }
}

pub fn build_list_query(
    limit: i64,
    types: &[String],
    tag: Option<&str>,
    sort: Option<SortOrder>,
    query: Option<&str>,
) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    if let Some(q) = query {
        serializer.append_pair("q", q);
    }
    serializer.append_pair("limit", &limit.to_string());
    for ty in types {
        serializer.append_pair("type", ty);
    }
    if let Some(tag) = tag {
        serializer.append_pair("tag", tag);
    }
    if let Some(sort) = sort {
        serializer.append_pair("sort", sort.as_str());
    }
    format!("?{}", serializer.finish())
}

pub fn build_watch_query(types: &[String], tag: Option<&str>) -> String {
    if types.is_empty() && tag.is_none() {
        return String::new();
    }
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for ty in types {
        serializer.append_pair("type", ty);
    }
    if let Some(tag) = tag {
        serializer.append_pair("tag", tag);
    }
    format!("?{}", serializer.finish())
}

pub(super) fn colorize(text: &str, ansi: &str) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("{ansi}{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_completion_flag_parses_supported_shells_case_insensitively() {
        for (arg, expected) in [
            ("bash", CompletionShell::Bash),
            ("ZSH", CompletionShell::Zsh),
            ("Fish", CompletionShell::Fish),
            ("powershell", CompletionShell::Powershell),
            ("elvish", CompletionShell::Elvish),
        ] {
            let cli = RootCli::try_parse_from(["crosspaste", "--generate-completion", arg])
                .unwrap_or_else(|e| panic!("failed to parse shell {arg}: {e}"));
            assert_eq!(cli.generate_completion, Some(expected));
        }

        assert!(
            RootCli::try_parse_from(["crosspaste", "--generate-completion", "unknown"]).is_err()
        );
    }

    #[test]
    fn write_completion_script_emits_non_empty_scripts_with_subcommands() {
        for shell in [
            CompletionShell::Bash,
            CompletionShell::Zsh,
            CompletionShell::Fish,
            CompletionShell::Powershell,
            CompletionShell::Elvish,
        ] {
            let mut buf = Vec::new();
            write_completion_script(shell, &mut buf);
            let script = String::from_utf8(buf).expect("completion script should be valid UTF-8");
            assert!(
                !script.trim().is_empty(),
                "empty completion script for {shell:?}"
            );
            assert!(
                script.contains("crosspaste"),
                "missing command name in {shell:?} script"
            );
            assert!(
                script.contains("history")
                    && script.contains("status")
                    && script.contains("pick")
                    && script.contains("plugins"),
                "missing core subcommands in {shell:?} script"
            );
        }
    }

    #[test]
    fn devices_add_and_pair_address_args_parse_and_enforce_mutual_exclusion() {
        let add = RootCli::try_parse_from(["crosspaste", "devices", "add", "192.168.1.20:13200"])
            .expect("devices add should parse");
        match add.command {
            Some(CliSubcommand::Devices(DevicesArgs {
                subcommand: Some(DevicesSubcommand::Add { address }),
            })) => assert_eq!(address, "192.168.1.20:13200"),
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let by_flag =
            RootCli::try_parse_from(["crosspaste", "pair", "--address", "ubuntu.orb.local"])
                .expect("pair --address should parse");
        match by_flag.command {
            Some(CliSubcommand::Pair(args)) => {
                assert_eq!(args.address.as_deref(), Some("ubuntu.orb.local"));
                assert_eq!(args.address_pos, None);
                assert_eq!(args.target, None);
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let by_pos = RootCli::try_parse_from(["crosspaste", "pair", "10.0.0.5:13129"])
            .expect("pair <host:port> should parse");
        match by_pos.command {
            Some(CliSubcommand::Pair(args)) => {
                assert_eq!(args.address, None);
                assert_eq!(args.address_pos.as_deref(), Some("10.0.0.5:13129"));
                assert_eq!(args.target, None);
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }

        assert!(
            RootCli::try_parse_from([
                "crosspaste",
                "pair",
                "--target",
                "peer-1",
                "--address",
                "10.0.0.5",
            ])
            .is_err()
        );
        assert!(
            RootCli::try_parse_from(["crosspaste", "pair", "--target", "peer-1", "10.0.0.5"])
                .is_err()
        );
        assert!(
            RootCli::try_parse_from(["crosspaste", "pair", "--address", "10.0.0.5", "10.0.0.6",])
                .is_err()
        );
    }

    #[test]
    fn plugins_subcommands_parse_correctly() {
        let bare =
            RootCli::try_parse_from(["crosspaste", "plugins"]).expect("bare plugins should parse");
        assert!(matches!(
            bare.command,
            Some(CliSubcommand::Plugins(PluginsArgs { subcommand: None }))
        ));

        let list = RootCli::try_parse_from(["crosspaste", "plugins", "list"])
            .expect("plugins list should parse");
        assert!(matches!(
            list.command,
            Some(CliSubcommand::Plugins(PluginsArgs {
                subcommand: Some(PluginsSubcommand::List),
            }))
        ));

        let enable =
            RootCli::try_parse_from(["crosspaste", "plugins", "enable", "crosspaste-mouse"])
                .expect("plugins enable should parse");
        match enable.command {
            Some(CliSubcommand::Plugins(PluginsArgs {
                subcommand: Some(PluginsSubcommand::Enable { plugin, yes }),
            })) => {
                assert_eq!(plugin, "crosspaste-mouse");
                assert!(!yes);
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let enable_yes = RootCli::try_parse_from([
            "crosspaste",
            "--json",
            "plugins",
            "enable",
            "-y",
            "com.crosspaste.mouse",
        ])
        .expect("plugins enable -y should parse");
        assert!(enable_yes.json);
        match enable_yes.command {
            Some(CliSubcommand::Plugins(PluginsArgs {
                subcommand: Some(PluginsSubcommand::Enable { plugin, yes }),
            })) => {
                assert_eq!(plugin, "com.crosspaste.mouse");
                assert!(yes);
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let disable = RootCli::try_parse_from(["crosspaste", "plugins", "disable", "translate"])
            .expect("plugins disable should parse");
        match disable.command {
            Some(CliSubcommand::Plugins(PluginsArgs {
                subcommand: Some(PluginsSubcommand::Disable { plugin }),
            })) => assert_eq!(plugin, "translate"),
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let restart =
            RootCli::try_parse_from(["crosspaste", "plugins", "restart", "crosspaste-mouse"])
                .expect("plugins restart should parse");
        match restart.command {
            Some(CliSubcommand::Plugins(PluginsArgs {
                subcommand: Some(PluginsSubcommand::Restart { plugin }),
            })) => assert_eq!(plugin, "crosspaste-mouse"),
            other => panic!("unexpected parsed command: {other:?}"),
        }

        assert!(RootCli::try_parse_from(["crosspaste", "plugins", "enable"]).is_err());
        assert!(RootCli::try_parse_from(["crosspaste", "plugins", "disable"]).is_err());
        assert!(RootCli::try_parse_from(["crosspaste", "plugins", "restart"]).is_err());
    }
}
