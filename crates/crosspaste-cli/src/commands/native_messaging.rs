//! Chrome Native Messaging Host stdio bridge (`crosspaste native-messaging-host` and direct
//! `chrome-extension://<id>/` invocation).
//!
//! Reads the desktop app's restricted `native-host-state.json` (plus PID liveness verification),
//! pushes 4-byte LE JSON state frames immediately on connect / change and every 4 seconds,
//! consumes inbound `{ "type": "extension_status", ... }` frames from the extension, and exits
//! immediately (closing stdio) when the desktop process exits or Chrome closes stdin.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use crosspaste_cli_protocol::native_messaging::{
    DEV_EXTENSION_STATUS_DIR_NAME, DEV_STATE_FILE_NAME, EXTENSION_STATUS_DIR_NAME,
    ExtensionStatusFrame, ExtensionStatusReport, NativeHostState, NativeHostStatusMessage,
    STATE_FILE_NAME, extension_status_report_path, normalize_extension_id,
    parse_chrome_origin_extension_id, read_extension_status_report, read_native_host_state,
    read_native_message, write_native_message,
};
use crosspaste_cli_protocol::paths::{installed_default_user_dir, user_data_dir_override};
use crosspaste_cli_protocol::time::now_epoch_millis;
use serde::Serialize;

use crate::discovery::is_process_alive as is_process_alive_i64;

use super::EXIT_OK;

fn is_process_alive(pid: u32) -> bool {
    is_process_alive_i64(i64::from(pid))
}

fn write_restricted_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let encoded = serde_json::to_string_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "report path has no parent"))?;
    fs::create_dir_all(parent)?;
    let prefix = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("native-host");
    let mut temp = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(".tmp")
        .tempfile_in(parent)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }

    temp.write_all(encoded.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(4);
const MAX_ACCOUNT_FINGERPRINT_CHARS: usize = 64;

#[derive(Args, Debug, Default, Clone)]
pub struct NativeMessagingHostArgs {
    /// Explicit path to `native-host-state.json` (used for testing or isolated setups)
    #[arg(long = "state-file", hide = true)]
    pub state_file: Option<PathBuf>,

    /// Trailing arguments passed by Chromium (`chrome-extension://<id>/`, `--parent-window=<hwnd>`)
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    pub browser_args: Vec<String>,
}

/// Returns `true` when Chromium directly invokes the registered CLI executable from
/// `com.crosspaste.desktop.json` without an explicit subcommand:
/// - macOS / Linux: `<cli> chrome-extension://<id>/`
/// - Windows: `<cli.exe> chrome-extension://<id>/ --parent-window=<hwnd>` (either order)
pub fn is_chrome_native_messaging_invocation(args: &[OsString]) -> bool {
    if args.len() < 2 {
        return false;
    }
    let mut saw_origin = false;
    for raw in &args[1..] {
        let Some(arg) = raw.to_str() else {
            return false;
        };
        if parse_chrome_origin_extension_id(arg).is_some() {
            saw_origin = true;
        } else if is_windows_parent_window_arg(arg) {
            continue;
        } else {
            return false;
        }
    }
    saw_origin
}

fn is_windows_parent_window_arg(arg: &str) -> bool {
    arg.strip_prefix("--parent-window=")
        .is_some_and(|val| !val.is_empty() && val.bytes().all(|b| b.is_ascii_digit()))
}

fn extract_caller_extension_id(browser_args: &[String]) -> Option<String> {
    browser_args
        .iter()
        .find_map(|arg| parse_chrome_origin_extension_id(arg))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StateCandidate {
    state_path: PathBuf,
    report_dir: PathBuf,
}

fn companion_report_dir(state_path: &Path) -> PathBuf {
    let report_dir_name = if state_path
        .file_name()
        .is_some_and(|name| name == DEV_STATE_FILE_NAME)
    {
        DEV_EXTENSION_STATUS_DIR_NAME
    } else {
        EXTENSION_STATUS_DIR_NAME
    };
    state_path
        .parent()
        .map(|parent| parent.join(report_dir_name))
        .unwrap_or_else(|| PathBuf::from(report_dir_name))
}

fn resolve_state_candidates(explicit_state_file: Option<&Path>) -> Vec<StateCandidate> {
    if let Some(explicit) = explicit_state_file {
        return vec![StateCandidate {
            state_path: explicit.to_path_buf(),
            report_dir: companion_report_dir(explicit),
        }];
    }
    if let Some(override_dir) = user_data_dir_override() {
        let state_path = override_dir.join(STATE_FILE_NAME);
        let report_dir = override_dir.join(EXTENSION_STATUS_DIR_NAME);
        return vec![StateCandidate {
            state_path,
            report_dir,
        }];
    }
    let Ok(default_dir) = installed_default_user_dir() else {
        return Vec::new();
    };
    vec![
        StateCandidate {
            state_path: default_dir.join(STATE_FILE_NAME),
            report_dir: default_dir.join(EXTENSION_STATUS_DIR_NAME),
        },
        StateCandidate {
            state_path: default_dir.join(DEV_STATE_FILE_NAME),
            report_dir: default_dir.join(DEV_EXTENSION_STATUS_DIR_NAME),
        },
    ]
}

fn read_live_state<FAlive>(path: &Path, is_alive: &FAlive) -> Option<NativeHostState>
where
    FAlive: Fn(u32) -> bool,
{
    let state = read_native_host_state(path)?;
    if !state.is_running_status() || !is_alive(state.pid) {
        return None;
    }
    Some(state)
}

fn find_initial_live_candidate<FAlive>(
    candidates: &[StateCandidate],
    is_alive: &FAlive,
) -> Option<(StateCandidate, NativeHostState)>
where
    FAlive: Fn(u32) -> bool,
{
    for candidate in candidates {
        if let Some(state) = read_live_state(&candidate.state_path, is_alive) {
            return Some((candidate.clone(), state));
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
struct BridgeConfig {
    poll_interval: Duration,
    heartbeat_interval: Duration,
    bridge_pid: u32,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            poll_interval: DEFAULT_POLL_INTERVAL,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            bridge_pid: std::process::id(),
        }
    }
}

/// Runs the Chrome Native Messaging Host stdio bridge using real stdin/stdout.
pub fn run_native_messaging_host(args: NativeMessagingHostArgs) -> u8 {
    let candidates = resolve_state_candidates(args.state_file.as_deref());
    let caller_extension_id = extract_caller_extension_id(&args.browser_args);
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_bridge_io(
        &candidates,
        caller_extension_id,
        stdin,
        stdout.lock(),
        BridgeConfig::default(),
        is_process_alive,
    );
    EXIT_OK
}

fn run_bridge_io<R, W, FAlive>(
    candidates: &[StateCandidate],
    caller_extension_id: Option<String>,
    mut stdin: R,
    mut stdout: W,
    config: BridgeConfig,
    is_alive: FAlive,
) where
    R: Read + Send + 'static,
    W: Write,
    FAlive: Fn(u32) -> bool,
{
    let Some((active, initial_state)) = find_initial_live_candidate(candidates, &is_alive) else {
        return;
    };

    let shutdown = Arc::new(AtomicBool::new(false));
    let wrote_report = Arc::new(AtomicBool::new(false));

    let stdin_shutdown = Arc::clone(&shutdown);
    let stdin_wrote_report = Arc::clone(&wrote_report);
    let bridge_pid = config.bridge_pid;
    let report_path = extension_status_report_path(&active.report_dir, bridge_pid);
    let stdin_report_path = report_path.clone();

    // Dedicated stdin reader thread handles Chrome disconnect (EOF) and extension status frames
    // asynchronously from the outbound state heartbeat loop.
    let _stdin_thread = thread::spawn(move || {
        while !stdin_shutdown.load(Ordering::Relaxed) {
            match read_native_message(&mut stdin) {
                Ok(Some(payload)) => {
                    handle_inbound_frame(
                        &payload,
                        &stdin_report_path,
                        bridge_pid,
                        caller_extension_id.as_deref(),
                        &stdin_wrote_report,
                    );
                }
                Ok(None) | Err(_) => {
                    stdin_shutdown.store(true, Ordering::Release);
                    break;
                }
            }
        }
    });

    let mut last_sent: Option<NativeHostStatusMessage> = None;
    let mut last_sent_at = Instant::now();
    let mut current_state = initial_state;

    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        let msg = current_state.to_status_message();
        let should_send =
            last_sent.as_ref() != Some(&msg) || last_sent_at.elapsed() >= config.heartbeat_interval;
        if should_send {
            if write_native_message(&mut stdout, &msg).is_err() {
                break;
            }
            last_sent = Some(msg);
            last_sent_at = Instant::now();
        }

        thread::sleep(config.poll_interval);

        if shutdown.load(Ordering::Acquire) {
            break;
        }

        match read_live_state(&active.state_path, &is_alive) {
            Some(next) => current_state = next,
            None => break,
        }
    }

    shutdown.store(true, Ordering::Release);
    if wrote_report.load(Ordering::Acquire) {
        cleanup_own_extension_report(&report_path, bridge_pid);
    }
}

fn handle_inbound_frame(
    payload: &[u8],
    report_path: &Path,
    bridge_pid: u32,
    caller_extension_id: Option<&str>,
    wrote_report: &AtomicBool,
) {
    let Ok(frame) = serde_json::from_slice::<ExtensionStatusFrame>(payload) else {
        return;
    };
    if !frame.is_extension_status() {
        return;
    }

    let extension_id = frame
        .extension_id
        .as_deref()
        .and_then(normalize_extension_id)
        .or_else(|| caller_extension_id.map(ToOwned::to_owned));
    let account_fingerprint = frame.account_fingerprint.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_ACCOUNT_FINGERPRINT_CHARS {
            None
        } else {
            Some(trimmed.to_ascii_lowercase())
        }
    });

    let report = ExtensionStatusReport {
        bridge_pid,
        extension_id,
        cloud_sync_enabled: frame.cloud_sync_enabled,
        cloud_signed_in: frame.cloud_signed_in,
        account_fingerprint,
        reported_at_ms: now_epoch_millis(),
    };

    if write_restricted_json_atomic(report_path, &report).is_ok() {
        wrote_report.store(true, Ordering::Release);
    }
}

fn cleanup_own_extension_report(report_path: &Path, bridge_pid: u32) {
    let is_ours = read_extension_status_report(report_path)
        .is_some_and(|report| report.bridge_pid == bridge_pid);
    if is_ours {
        let _ = fs::remove_file(report_path);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::mpsc;

    use crosspaste_cli_protocol::native_messaging::{
        EXTENSION_STATUS_TYPE, HOST_STATUS_RUNNING, encode_native_message,
    };

    use super::*;

    /// Blocking test reader backed by an mpsc channel so tests can feed frames and trigger EOF
    /// deterministically at any instant.
    struct ChannelReader {
        rx: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
        offset: usize,
    }

    impl ChannelReader {
        fn new() -> (mpsc::Sender<Vec<u8>>, Self) {
            let (tx, rx) = mpsc::channel();
            (
                tx,
                Self {
                    rx,
                    buf: Vec::new(),
                    offset: 0,
                },
            )
        }
    }

    impl Read for ChannelReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while self.offset >= self.buf.len() {
                match self.rx.recv() {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.offset = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let available = &self.buf[self.offset..];
            let n = available.len().min(out.len());
            out[..n].copy_from_slice(&available[..n]);
            self.offset += n;
            Ok(n)
        }
    }

    /// Thread-safe writer capturing every flushed frame for live assertions.
    #[derive(Clone, Default)]
    struct SharedBuffer {
        inner: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl SharedBuffer {
        fn decode_all_messages(&self) -> Vec<NativeHostStatusMessage> {
            let bytes = self.inner.lock().unwrap().clone();
            let mut cursor = Cursor::new(bytes);
            let mut out = Vec::new();
            while let Ok(Some(raw)) = read_native_message(&mut cursor) {
                out.push(serde_json::from_slice(&raw).unwrap());
            }
            out
        }
    }

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.inner.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn detects_direct_chrome_native_messaging_invocations_and_ignores_normal_cli() {
        let os = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();

        assert!(is_chrome_native_messaging_invocation(&os(&[
            "crosspaste-cli",
            "chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/",
        ])));
        assert!(is_chrome_native_messaging_invocation(&os(&[
            "crosspaste-cli.exe",
            "chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/",
            "--parent-window=6752474",
        ])));
        assert!(is_chrome_native_messaging_invocation(&os(&[
            "crosspaste-cli.exe",
            "--parent-window=0",
            "chrome-extension://nhgceglolckclkadihbcjgnbdlfbkkal/",
        ])));

        assert!(!is_chrome_native_messaging_invocation(&os(&["crosspaste"])));
        assert!(!is_chrome_native_messaging_invocation(&os(&[
            "crosspaste",
            "copy",
            "chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/",
        ])));
        assert!(!is_chrome_native_messaging_invocation(&os(&[
            "crosspaste",
            "--parent-window=1234",
        ])));
        assert!(!is_chrome_native_messaging_invocation(&os(&[
            "crosspaste",
            "native-messaging-host",
        ])));
    }

    #[test]
    fn bridge_exits_immediately_without_output_when_desktop_is_not_alive() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join(STATE_FILE_NAME);
        let state = NativeHostState {
            pid: 999_999,
            status: HOST_STATUS_RUNNING.to_owned(),
            cloud_signed_in: true,
            cloud_sync_enabled: true,
            account_fingerprint: Some("0123456789abcdef".to_owned()),
        };
        write_restricted_json_atomic(&state_path, &state).unwrap();

        let candidates = resolve_state_candidates(Some(&state_path));
        let (_tx, reader) = ChannelReader::new();
        let out = SharedBuffer::default();
        run_bridge_io(
            &candidates,
            None,
            reader,
            out.clone(),
            BridgeConfig {
                poll_interval: Duration::from_millis(10),
                heartbeat_interval: Duration::from_millis(50),
                bridge_pid: std::process::id(),
            },
            |_| false,
        );

        assert!(out.decode_all_messages().is_empty());
    }

    #[test]
    fn bridge_pushes_initial_and_updated_state_consumes_extension_status_and_exits_on_pid_death() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join(STATE_FILE_NAME);
        let report_dir = dir.path().join(EXTENSION_STATUS_DIR_NAME);
        let report_path = extension_status_report_path(&report_dir, 7777);

        let initial = NativeHostState {
            pid: 4242,
            status: HOST_STATUS_RUNNING.to_owned(),
            cloud_signed_in: false,
            cloud_sync_enabled: false,
            account_fingerprint: None,
        };
        write_restricted_json_atomic(&state_path, &initial).unwrap();

        let candidates = resolve_state_candidates(Some(&state_path));
        let (stdin_tx, reader) = ChannelReader::new();
        let out = SharedBuffer::default();
        let alive = Arc::new(AtomicBool::new(true));

        let alive_for_bridge = Arc::clone(&alive);
        let out_for_bridge = out.clone();
        let bridge_handle = thread::spawn(move || {
            run_bridge_io(
                &candidates,
                Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh".to_owned()),
                reader,
                out_for_bridge,
                BridgeConfig {
                    poll_interval: Duration::from_millis(15),
                    heartbeat_interval: Duration::from_secs(30),
                    bridge_pid: 7777,
                },
                move |pid| pid == 4242 && alive_for_bridge.load(Ordering::Acquire),
            );
        });

        // 1. Wait for initial state frame.
        let deadline = Instant::now() + Duration::from_secs(2);
        while out.decode_all_messages().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let msgs = out.decode_all_messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].status, HOST_STATUS_RUNNING);
        assert!(!msgs[0].cloud_signed_in);
        assert!(!msgs[0].cloud_sync_enabled);

        // 2. Update native-host-state.json -> bridge pushes updated state immediately.
        let updated = NativeHostState {
            pid: 4242,
            status: HOST_STATUS_RUNNING.to_owned(),
            cloud_signed_in: true,
            cloud_sync_enabled: true,
            account_fingerprint: Some("0123456789abcdef".to_owned()),
        };
        write_restricted_json_atomic(&state_path, &updated).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while out.decode_all_messages().len() < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let msgs = out.decode_all_messages();
        assert_eq!(msgs.len(), 2);
        assert!(msgs[1].cloud_signed_in);
        assert!(msgs[1].cloud_sync_enabled);
        assert_eq!(
            msgs[1].account_fingerprint.as_deref(),
            Some("0123456789abcdef")
        );

        // 3. Send inbound extension_status frame -> persisted to native-host-extension-status.json.
        let inbound = ExtensionStatusFrame {
            kind: EXTENSION_STATUS_TYPE.to_owned(),
            cloud_sync_enabled: true,
            cloud_signed_in: Some(true),
            account_fingerprint: Some("0123456789abcdef".to_owned()),
            extension_id: None,
        };
        stdin_tx
            .send(encode_native_message(&inbound).unwrap())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while read_extension_status_report(&report_path).is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let report = read_extension_status_report(&report_path).unwrap();
        assert_eq!(report.bridge_pid, 7777);
        assert_eq!(
            report.extension_id.as_deref(),
            Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh")
        );
        assert!(report.cloud_sync_enabled);

        // 4. Desktop PID dies -> bridge exits promptly and cleans up its own extension report.
        alive.store(false, Ordering::Release);
        drop(stdin_tx);
        bridge_handle.join().unwrap();
        assert!(!report_path.exists());
    }
}
