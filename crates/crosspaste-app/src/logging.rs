//! Desktop rolling file logger, dynamic `enableDebugMode` level reloader, panic hook, and
//! pre-bootstrap startup failure log (1:1 port of Kotlin `DesktopCrossPasteLogger.kt` and
//! `StartupFailure.kt`).
//!
//! Design:
//! - Writes plain-text, local-timestamped, immediately flushed log records to
//!   `<user_dir>/logs/crosspaste.log`.
//! - Rotates daily to `crosspaste.log.<YYYY-MM-DD>.log` (and `.<seq>.log` if multiple
//!   rotations happen on the same day due to the single-file safety cap), keeping at most
//!   [`MAX_HISTORY_DAYS`] days and [`TOTAL_SIZE_CAP_BYTES`] (10 MiB) total across active and
//!   archived logs.
//! - Uses `tracing_subscriber::filter::Targets` + `reload::Layer` (no regex / `env-filter`
//!   bloat) so toggling `general.enableDebugMode` (e.g. via the About logo multi-tap or CLI
//!   config) switches live logging between `INFO` and `DEBUG` immediately without restarting.
//! - Supports early stderr initialization (used by Linux GUI and `--headless`) followed by
//!   attaching the rolling file writer once `app.lock` is acquired, ensuring a rejected second
//!   instance (`AlreadyRunning`) never rotates or races on the active instance's log file.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, RwLock};
use std::time::UNIX_EPOCH;

use crosspaste_core::time::{local_timestamp_millis, local_today_ymd, local_ymd, ymd_days_between};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::Registry;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer as FmtWriter;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;

use crate::paths;

/// Active log file name inside `<user_dir>/logs/` (Kotlin `crosspaste.log`).
pub const LOG_FILE_NAME: &str = "crosspaste.log";

/// Pre-logger / fatal startup failure log name (Kotlin `StartupFailure.FILE_NAME`).
pub const STARTUP_FAILURE_LOG_FILE_NAME: &str = "startup-failure.log";

/// Maximum age in calendar days for rotated daily log archives (Kotlin `maxHistory = 7`).
pub const MAX_HISTORY_DAYS: i64 = 7;

/// Total size cap across active and archived `crosspaste.log*` files (Kotlin `10 MiB`).
pub const TOTAL_SIZE_CAP_BYTES: u64 = 10 * 1024 * 1024;

/// Single-file size threshold triggering an intra-day rollover so runaway debug logging within a
/// single day cannot grow unbounded past [`TOTAL_SIZE_CAP_BYTES`].
pub const MAX_ACTIVE_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// Maximum size for `startup-failure.log` before rotating/truncating.
const STARTUP_FAILURE_MAX_BYTES: u64 = 1024 * 1024;

/// Target name used for native desktop shell logs routed via FFI (`apps/macos`, `apps/windows`).
pub const SHELL_LOG_TARGET: &str = "crosspaste_shell";

/// Log levels accepted from foreign native desktop shells (Swift / C#).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellLogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

/// First-party targets promoted to `DEBUG` when `general.enableDebugMode` is enabled.
const CROSSPASTE_DEBUG_TARGETS: &[&str] = &[
    "crosspaste_app",
    "crosspaste_core",
    "crosspaste_crypto",
    "crosspaste_storage",
    "crosspaste_platform",
    "crosspaste_plugin",
    "crosspaste_mcp",
    "crosspaste_ui_core",
    "crosspaste_ffi",
    "crosspaste_cli",
    "crosspaste_cli_protocol",
    "crosspaste_linux",
    SHELL_LOG_TARGET,
    // Mirror Kotlin `DesktopCrossPasteLogger`: mDNS diagnostics are noisy at INFO/normal runs
    // but promoted to DEBUG when debug mode is explicitly enabled.
    "mdns_sd",
];

/// Noisy third-party targets capped at `WARN` so HTTP/TLS/HTML/DBus internals never drown out
/// CrossPaste diagnostics or exhaust the 10 MiB log cap.
const NOISY_DEPENDENCY_TARGETS: &[&str] = &[
    "hyper",
    "hyper_util",
    "h2",
    "reqwest",
    "rustls",
    "tungstenite",
    "tokio_tungstenite",
    "zbus",
    "html5ever",
    "selectors",
    "polling",
    "mio",
    "fontdb",
];

/// Builds the default [`Targets`] filter for either normal (`INFO`) or debug (`DEBUG`) mode.
pub fn build_targets(debug_mode: bool) -> Targets {
    let mut targets = Targets::new().with_default(LevelFilter::INFO);
    for dep in NOISY_DEPENDENCY_TARGETS {
        targets = targets.with_target(*dep, LevelFilter::WARN);
    }
    if debug_mode {
        for crate_target in CROSSPASTE_DEBUG_TARGETS {
            targets = targets.with_target(*crate_target, LevelFilter::DEBUG);
        }
    } else {
        targets = targets.with_target("mdns_sd", LevelFilter::WARN);
    }
    targets
}

/// Parses `RUST_LOG` into [`Targets`] without pulling in regex-based `EnvFilter`.
fn parse_rust_log_env() -> (Option<Targets>, Option<String>) {
    match std::env::var("RUST_LOG") {
        Ok(raw) if raw.trim().is_empty() => (None, None),
        Ok(raw) => match Targets::from_str(&raw) {
            Ok(targets) => (Some(targets), None),
            Err(err) => (None, Some(format!("invalid RUST_LOG: {err}"))),
        },
        Err(std::env::VarError::NotPresent) => (None, None),
        Err(std::env::VarError::NotUnicode(_)) => {
            (None, Some("invalid non-UTF-8 RUST_LOG".to_owned()))
        }
    }
}

struct LocalDateTimeTimer;

impl FormatTime for LocalDateTimeTimer {
    fn format_time(&self, w: &mut FmtWriter<'_>) -> fmt::Result {
        w.write_str(&local_timestamp_millis())
    }
}

#[derive(Debug, Clone, Copy)]
struct RollingPolicy {
    max_history_days: i64,
    total_size_cap_bytes: u64,
    max_active_file_bytes: u64,
}

impl Default for RollingPolicy {
    fn default() -> Self {
        Self {
            max_history_days: MAX_HISTORY_DAYS,
            total_size_cap_bytes: TOTAL_SIZE_CAP_BYTES,
            max_active_file_bytes: MAX_ACTIVE_FILE_BYTES,
        }
    }
}

struct RollingState {
    file: Option<File>,
    current_date: String,
    current_size: u64,
    archived_bytes: u64,
}

/// Thread-safe daily- and size-rolling file writer backing `<user_dir>/logs/crosspaste.log`.
pub struct RollingLogWriter {
    logs_dir: PathBuf,
    log_path: PathBuf,
    policy: RollingPolicy,
    today_fn: Arc<dyn Fn() -> String + Send + Sync>,
    state: Mutex<RollingState>,
}

impl RollingLogWriter {
    /// Opens `<logs_dir>/crosspaste.log` with Kotlin-compatible daily rotation (`7` days / `10 MiB`).
    pub fn open(logs_dir: PathBuf) -> io::Result<Self> {
        Self::open_with_policy(
            logs_dir,
            RollingPolicy::default(),
            Arc::new(local_today_ymd),
        )
    }

    fn open_with_policy(
        logs_dir: PathBuf,
        policy: RollingPolicy,
        today_fn: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> io::Result<Self> {
        fs::create_dir_all(&logs_dir)?;
        let log_path = logs_dir.join(LOG_FILE_NAME);
        let today = (today_fn)();

        // Rotate a pre-existing `crosspaste.log` if it belongs to an earlier calendar day or
        // already exceeds the single-file safety cap.
        let mut initial_size = 0u64;
        if let Ok(meta) = fs::metadata(&log_path)
            && meta.is_file()
        {
            let file_size = meta.len();
            if file_size > 0 {
                let file_date = file_mtime_ymd(&meta).unwrap_or_else(|| today.clone());
                if file_date != today || file_size >= policy.max_active_file_bytes {
                    let archive = next_archive_path(&logs_dir, &file_date);
                    let _ = fs::rename(&log_path, &archive);
                } else {
                    initial_size = file_size;
                }
            }
        }

        let file = open_append_file(&log_path)?;
        // Re-check actual file length in case a failed rename kept existing bytes in place.
        if let Ok(meta) = file.metadata() {
            initial_size = meta.len();
        }

        let archived_bytes =
            prune_rotated_logs(&logs_dir, &today, initial_size, policy).unwrap_or(0);

        Ok(Self {
            logs_dir,
            log_path,
            policy,
            today_fn,
            state: Mutex::new(RollingState {
                file: Some(file),
                current_date: today,
                current_size: initial_size,
                archived_bytes,
            }),
        })
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    /// Atomically writes one formatted log record (rotating first if needed) and flushes immediately.
    pub fn write_record(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let today = (self.today_fn)();

        let record_len = bytes.len() as u64;
        let needs_date_rollover = state.current_date != today && state.current_size > 0;
        let needs_size_rollover = state.current_size > 0
            && state.current_size.saturating_add(record_len) > self.policy.max_active_file_bytes;

        let mut pruned_now = false;
        if needs_date_rollover || needs_size_rollover {
            let archive_date = state.current_date.clone();
            if let Some(mut old_file) = state.file.take() {
                let _ = old_file.flush();
            }
            let archive_path = next_archive_path(&self.logs_dir, &archive_date);
            let rotated = fs::rename(&self.log_path, &archive_path).is_ok();
            match open_append_file(&self.log_path) {
                Ok(new_file) => {
                    let size = if rotated {
                        0
                    } else {
                        new_file.metadata().map(|m| m.len()).unwrap_or(0)
                    };
                    state.file = Some(new_file);
                    state.current_date = today.clone();
                    state.current_size = size;
                }
                Err(_) => {
                    state.file = None;
                }
            }
            let projected_active = state.current_size.saturating_add(record_len);
            if let Some(remaining) =
                prune_rotated_logs(&self.logs_dir, &today, projected_active, self.policy)
            {
                state.archived_bytes = remaining;
            }
            pruned_now = true;
        } else if state.current_date != today {
            state.current_date = today.clone();
            let projected_active = state.current_size.saturating_add(record_len);
            if let Some(remaining) =
                prune_rotated_logs(&self.logs_dir, &today, projected_active, self.policy)
            {
                state.archived_bytes = remaining;
            }
            pruned_now = true;
        }

        let mut reopened_file = false;
        if state.file.is_none()
            && let Ok(reopened) = open_append_file(&self.log_path)
        {
            state.current_size = reopened.metadata().map(|m| m.len()).unwrap_or(0);
            state.file = Some(reopened);
            reopened_file = true;
        }

        // Enforce the total size cap between rotations too so an active file growing toward
        // `max_active_file_bytes` alongside existing archives never pushes total bytes over cap.
        let projected_active = state.current_size.saturating_add(record_len);
        if (!pruned_now || reopened_file)
            && state.archived_bytes > 0
            && projected_active.saturating_add(state.archived_bytes)
                > self.policy.total_size_cap_bytes
            && let Some(remaining) = prune_rotated_logs(
                &self.logs_dir,
                &state.current_date,
                projected_active,
                self.policy,
            )
        {
            state.archived_bytes = remaining;
        }

        if let Some(file) = state.file.as_mut()
            && file.write_all(bytes).is_ok()
        {
            let _ = file.flush();
            state.current_size = state.current_size.saturating_add(record_len);
        }
    }

    pub fn flush(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(file) = state.file.as_mut() {
            let _ = file.flush();
        }
    }
}

fn open_append_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn file_mtime_ymd(meta: &fs::Metadata) -> Option<String> {
    let modified = meta.modified().ok()?;
    let millis = modified.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let millis_i64 = i64::try_from(millis).ok()?;
    Some(local_ymd(millis_i64))
}

/// Computes the next strictly monotonic archive path for `date_ymd`, using Kotlin's
/// `crosspaste.log.YYYY-MM-DD.log` when no archive for `date_ymd` exists yet and strictly
/// increasing `.1.log`, `.2.log`, ... above the highest existing sequence for `date_ymd` so
/// pruning older archives never lets a newer archive reuse a lower sequence number.
fn next_archive_path(logs_dir: &Path, date_ymd: &str) -> PathBuf {
    let mut max_seq: Option<u32> = None;
    if let Ok(entries) = fs::read_dir(logs_dir) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some((entry_date, seq)) = parse_rotated_archive_name(&name)
                && entry_date == date_ymd
            {
                max_seq = Some(max_seq.map_or(seq, |prev| prev.max(seq)));
            }
        }
    }
    match max_seq {
        None => logs_dir.join(format!("{LOG_FILE_NAME}.{date_ymd}.log")),
        Some(prev) => {
            let next_seq = prev.saturating_add(1);
            logs_dir.join(format!("{LOG_FILE_NAME}.{date_ymd}.{next_seq}.log"))
        }
    }
}

/// Parses rotated archive filenames (`crosspaste.log.YYYY-MM-DD.log` or
/// `crosspaste.log.YYYY-MM-DD.<seq>.log`) into `(date_ymd, seq)`.
fn parse_rotated_archive_name(file_name: &str) -> Option<(&str, u32)> {
    let prefix = const_archive_prefix();
    let rest = file_name.strip_prefix(prefix)?.strip_suffix(".log")?;
    if let Some((date, seq_str)) = rest.split_once('.') {
        if !is_valid_ymd_shape(date) {
            return None;
        }
        let seq = seq_str.parse::<u32>().ok()?;
        Some((date, seq))
    } else if is_valid_ymd_shape(rest) {
        Some((rest, 0))
    } else {
        None
    }
}

fn const_archive_prefix() -> &'static str {
    "crosspaste.log."
}

fn is_valid_ymd_shape(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn prune_rotated_logs(
    logs_dir: &Path,
    today_ymd: &str,
    active_size: u64,
    policy: RollingPolicy,
) -> Option<u64> {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return None;
    };

    struct ArchiveEntry {
        path: PathBuf,
        date_ymd: String,
        seq: u32,
        size: u64,
    }

    let mut kept: Vec<ArchiveEntry> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some((date_ymd, seq)) = parse_rotated_archive_name(name) else {
            continue;
        };
        let date_ymd = date_ymd.to_owned();
        if let Some(age_days) = ymd_days_between(&date_ymd, today_ymd)
            && age_days > policy.max_history_days
        {
            let _ = fs::remove_file(&path);
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        kept.push(ArchiveEntry {
            path,
            date_ymd,
            seq,
            size,
        });
    }

    kept.sort_by(|a, b| a.date_ymd.cmp(&b.date_ymd).then_with(|| a.seq.cmp(&b.seq)));

    let mut archived_bytes: u64 = kept.iter().map(|e| e.size).sum();
    for entry in kept {
        if active_size.saturating_add(archived_bytes) <= policy.total_size_cap_bytes {
            break;
        }
        if fs::remove_file(&entry.path).is_ok() {
            archived_bytes = archived_bytes.saturating_sub(entry.size);
        }
    }
    Some(archived_bytes)
}

/// Per-event line buffer that writes a complete formatted record atomically on drop so concurrent
/// threads never interleave partial log lines.
struct EventLineWriter {
    target: Option<Arc<RollingLogWriter>>,
    buf: Vec<u8>,
}

impl Write for EventLineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.target.is_some() {
            self.buf.extend_from_slice(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventLineWriter {
    fn drop(&mut self) {
        if let Some(writer) = self.target.as_ref()
            && !self.buf.is_empty()
        {
            writer.write_record(&self.buf);
        }
    }
}

#[derive(Clone)]
struct AttachableFileMakeWriter {
    slot: Arc<RwLock<Option<Arc<RollingLogWriter>>>>,
}

impl<'a> MakeWriter<'a> for AttachableFileMakeWriter {
    type Writer = EventLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        let target = self
            .slot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned();
        let buf = if target.is_some() {
            Vec::with_capacity(256)
        } else {
            Vec::new()
        };
        EventLineWriter { target, buf }
    }
}

enum OptionalStderrWriter {
    Enabled(io::Stderr),
    Disabled,
}

impl Write for OptionalStderrWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Enabled(stderr) => stderr.write(buf),
            Self::Disabled => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Enabled(stderr) => stderr.flush(),
            Self::Disabled => Ok(()),
        }
    }
}

#[derive(Clone)]
struct ToggleableStderrMakeWriter {
    enabled: Arc<AtomicBool>,
}

impl<'a> MakeWriter<'a> for ToggleableStderrMakeWriter {
    type Writer = OptionalStderrWriter;

    fn make_writer(&'a self) -> Self::Writer {
        if self.enabled.load(Ordering::Relaxed) {
            OptionalStderrWriter::Enabled(io::stderr())
        } else {
            OptionalStderrWriter::Disabled
        }
    }
}

struct LoggingController {
    reload_handle: reload::Handle<Targets, Registry>,
    file_slot: Arc<RwLock<Option<Arc<RollingLogWriter>>>>,
    stderr_enabled: Arc<AtomicBool>,
    has_rust_log_override: bool,
    debug_mode: AtomicBool,
}

static CONTROLLER: OnceLock<LoggingController> = OnceLock::new();
static PANIC_HOOK_INSTALLED: Once = Once::new();
static PANIC_LOGS_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

fn ensure_controller(initial_debug_mode: bool, initial_stderr: bool) -> &'static LoggingController {
    CONTROLLER.get_or_init(|| {
        let (env_targets, invalid_env_msg) = parse_rust_log_env();
        let has_rust_log_override = env_targets.is_some();
        let initial_targets = env_targets.unwrap_or_else(|| build_targets(initial_debug_mode));

        let (filter_layer, reload_handle) = reload::Layer::new(initial_targets);
        let file_slot = Arc::new(RwLock::new(None));
        let stderr_enabled = Arc::new(AtomicBool::new(initial_stderr));

        let file_layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_timer(LocalDateTimeTimer)
            .with_target(true)
            .with_thread_names(true)
            .with_file(true)
            .with_line_number(true)
            .with_writer(AttachableFileMakeWriter {
                slot: file_slot.clone(),
            });

        let stderr_layer = tracing_subscriber::fmt::layer()
            .with_timer(LocalDateTimeTimer)
            .with_target(true)
            .with_writer(ToggleableStderrMakeWriter {
                enabled: stderr_enabled.clone(),
            });

        let _ = tracing_subscriber::registry()
            .with(filter_layer)
            .with(file_layer)
            .with(stderr_layer)
            .try_init();

        if let Some(msg) = invalid_env_msg {
            tracing::warn!("{msg}; falling back to default log level");
        }

        LoggingController {
            reload_handle,
            file_slot,
            stderr_enabled,
            has_rust_log_override,
            debug_mode: AtomicBool::new(initial_debug_mode),
        }
    })
}

/// Initializes the global subscriber early with stderr output enabled (and no log file attached
/// yet). Safe to call multiple times. Once `ServiceHost::start` acquires `app.lock`, it calls
/// [`attach_file_logger`] to attach `<user_dir>/logs/crosspaste.log` and apply `enableDebugMode`.
pub fn init_early_stderr() {
    let controller = ensure_controller(false, true);
    controller.stderr_enabled.store(true, Ordering::Release);
}

/// Ensures the global subscriber is installed, attaches the rolling file writer at
/// `<user_dir>/logs/crosspaste.log`, configures stderr mirroring, installs the panic hook, and
/// applies the initial `enableDebugMode` log level (unless overridden by `RUST_LOG` on startup).
pub fn attach_file_logger(
    user_dir: &Path,
    enable_debug_mode: bool,
    mirror_stderr: bool,
) -> io::Result<PathBuf> {
    let controller = ensure_controller(enable_debug_mode, mirror_stderr);
    if mirror_stderr {
        controller.stderr_enabled.store(true, Ordering::Release);
    }

    let logs_dir = paths::logs_dir(user_dir);
    let writer = Arc::new(RollingLogWriter::open(logs_dir.clone())?);
    let log_path = writer.log_path().to_path_buf();

    {
        let mut guard = controller
            .file_slot
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(writer);
    }

    update_panic_logs_dir(logs_dir);
    install_panic_hook();

    controller
        .debug_mode
        .store(enable_debug_mode, Ordering::Release);
    if !controller.has_rust_log_override {
        let _ = controller
            .reload_handle
            .reload(build_targets(enable_debug_mode));
    }

    Ok(log_path)
}

/// Dynamically switches live logging between `DEBUG` (`enabled = true`) and `INFO`
/// (`enabled = false`) without restarting the process.
pub fn set_debug_mode(enabled: bool) {
    let Some(controller) = CONTROLLER.get() else {
        return;
    };
    let prev = controller.debug_mode.swap(enabled, Ordering::AcqRel);
    if controller
        .reload_handle
        .reload(build_targets(enabled))
        .is_ok()
        && prev != enabled
    {
        let log_path = active_log_file_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<stderr>".to_owned());
        tracing::info!(
            debug_mode = enabled,
            level = if enabled { "DEBUG" } else { "INFO" },
            log_path = %log_path,
            "Updated runtime log level"
        );
    }
}

/// Returns whether runtime debug logging is currently enabled.
pub fn is_debug_mode() -> bool {
    CONTROLLER
        .get()
        .is_some_and(|c| c.debug_mode.load(Ordering::Acquire))
}

/// Returns the active `<user_dir>/logs/crosspaste.log` path if a file logger is attached.
pub fn active_log_file_path() -> Option<PathBuf> {
    let controller = CONTROLLER.get()?;
    let guard = controller
        .file_slot
        .read()
        .unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(|w| w.log_path().to_path_buf())
}

/// Flushes and detaches the active rolling log file, closing its OS file handle cleanly.
///
/// Called on `ServiceHost::shutdown()` before releasing `app.lock` so Windows tests and
/// relaunched processes never encounter open-handle sharing violations.
pub fn detach_file_logger() {
    let Some(controller) = CONTROLLER.get() else {
        return;
    };
    let previous = {
        let mut guard = controller
            .file_slot
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    if let Some(writer) = previous {
        writer.flush();
    }
}

/// Returns the active log file path when attached, or the default `<user_dir>/logs/crosspaste.log`
/// path when no file logger is currently attached.
pub fn resolved_log_file_path() -> PathBuf {
    active_log_file_path()
        .or_else(|| paths::default_log_file_path().ok())
        .unwrap_or_else(|| paths::fallback_logs_dir().join(LOG_FILE_NAME))
}

/// Flushes the attached log file if present.
pub fn flush() {
    if let Some(controller) = CONTROLLER.get()
        && let Some(writer) = controller
            .file_slot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned()
    {
        writer.flush();
    }
}

/// Routes a log event emitted by a native desktop shell (macOS Swift / Windows C#) into the
/// unified `tracing` pipeline under target [`SHELL_LOG_TARGET`].
pub fn emit_shell_log(level: ShellLogLevel, component: &str, message: &str) {
    match level {
        ShellLogLevel::Error => {
            tracing::error!(target: SHELL_LOG_TARGET, component = %component, "{message}");
        }
        ShellLogLevel::Warn => {
            tracing::warn!(target: SHELL_LOG_TARGET, component = %component, "{message}");
        }
        ShellLogLevel::Info => {
            tracing::info!(target: SHELL_LOG_TARGET, component = %component, "{message}");
        }
        ShellLogLevel::Debug => {
            tracing::debug!(target: SHELL_LOG_TARGET, component = %component, "{message}");
        }
    }
}

/// Appends a timestamped fatal startup failure or crash record to `<logs_dir>/startup-failure.log`
/// using plain file I/O (works even before `crosspaste.log` is initialized, matching Kotlin
/// `StartupFailure.writeLog`). Returns the written log path on success.
pub fn write_startup_failure_log(logs_dir: &Path, summary: &str) -> Option<PathBuf> {
    fs::create_dir_all(logs_dir).ok()?;
    let path = logs_dir.join(STARTUP_FAILURE_LOG_FILE_NAME);
    if let Ok(meta) = fs::metadata(&path)
        && meta.len() >= STARTUP_FAILURE_MAX_BYTES
    {
        let backup = logs_dir.join(format!("{STARTUP_FAILURE_LOG_FILE_NAME}.old"));
        let _ = fs::rename(&path, &backup);
    }
    let mut file = open_append_file(&path).ok()?;
    let entry = format!(
        "=== {} ===\n{}\n\n",
        local_timestamp_millis(),
        summary.trim_end()
    );
    file.write_all(entry.as_bytes()).ok()?;
    file.flush().ok()?;
    Some(path)
}

/// Resolves the best available log directory (`user_dir/logs`, or `paths::user_dir()/logs`, or
/// `~/.crosspaste/logs`) and appends `summary` to `startup-failure.log`.
pub fn record_startup_failure(user_dir: Option<&Path>, summary: &str) -> Option<PathBuf> {
    let logs_dir = user_dir
        .map(paths::logs_dir)
        .or_else(|| paths::user_dir().ok().map(|dir| paths::logs_dir(&dir)))
        .unwrap_or_else(paths::fallback_logs_dir);
    write_startup_failure_log(&logs_dir, summary)
}

fn update_panic_logs_dir(logs_dir: PathBuf) {
    let mut guard = PANIC_LOGS_DIR.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(logs_dir);
}

fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("<unnamed>");
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "<unknown>".to_owned());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".to_owned()
            };
            let backtrace = std::backtrace::Backtrace::capture();
            let summary = format!(
                "PANIC in thread '{thread_name}' at {location}: {payload}\nBacktrace:\n{backtrace}"
            );
            tracing::error!(thread = %thread_name, location = %location, "{payload}");
            flush();
            let logs_dir = PANIC_LOGS_DIR
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(dir) = logs_dir {
                let _ = write_startup_failure_log(&dir, &summary);
            }
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    fn test_clock(initial: &str) -> (Arc<StdMutex<String>>, Arc<dyn Fn() -> String + Send + Sync>) {
        let date = Arc::new(StdMutex::new(initial.to_owned()));
        let date_ref = date.clone();
        let clock = Arc::new(move || date_ref.lock().unwrap().clone());
        (date, clock)
    }

    #[test]
    fn rolling_writer_rotates_on_date_change_and_enforces_history_and_size_caps() {
        let dir = tempfile::tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let (date, clock) = test_clock("2026-12-20");

        let policy = RollingPolicy {
            max_history_days: 7,
            total_size_cap_bytes: 256,
            max_active_file_bytes: 100,
        };
        let writer = RollingLogWriter::open_with_policy(logs_dir.clone(), policy, clock).unwrap();

        // Day 1 write stays in active `crosspaste.log`.
        writer.write_record(b"day-1-entry\n");
        assert_eq!(
            fs::read_to_string(logs_dir.join(LOG_FILE_NAME)).unwrap(),
            "day-1-entry\n"
        );

        // Advance day -> previous `crosspaste.log` rolls to `crosspaste.log.2026-12-20.log`.
        *date.lock().unwrap() = "2026-12-21".to_owned();
        writer.write_record(b"day-2-entry\n");
        assert_eq!(
            fs::read_to_string(logs_dir.join("crosspaste.log.2026-12-20.log")).unwrap(),
            "day-1-entry\n"
        );
        assert_eq!(
            fs::read_to_string(logs_dir.join(LOG_FILE_NAME)).unwrap(),
            "day-2-entry\n"
        );

        // Advance 10 days -> `2026-12-20` (age 11) and `2026-12-21` (age 10) exceed 7-day history.
        *date.lock().unwrap() = "2026-12-31".to_owned();
        writer.write_record(b"day-12-entry\n");
        assert!(!logs_dir.join("crosspaste.log.2026-12-20.log").exists());
        assert!(!logs_dir.join("crosspaste.log.2026-12-21.log").exists());
        assert_eq!(
            fs::read_to_string(logs_dir.join(LOG_FILE_NAME)).unwrap(),
            "day-12-entry\n"
        );
    }

    fn total_managed_log_bytes(logs_dir: &Path) -> u64 {
        fs::read_dir(logs_dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == LOG_FILE_NAME || parse_rotated_archive_name(&name).is_some() {
                    Some(entry.metadata().unwrap().len())
                } else {
                    None
                }
            })
            .sum()
    }

    #[test]
    fn rolling_writer_enforces_total_size_cap_between_rotations() {
        let dir = tempfile::tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let (_date, clock) = test_clock("2026-12-31");

        // Each active file holds 2 records of 30 bytes (60B <= 65B); two archives + a growing
        // active file would hit 180B (> 150B) before the next rollover unless pruned mid-file.
        let policy = RollingPolicy {
            max_history_days: 7,
            total_size_cap_bytes: 150,
            max_active_file_bytes: 65,
        };
        let writer = RollingLogWriter::open_with_policy(logs_dir.clone(), policy, clock).unwrap();

        for i in 0..10 {
            let line = format!("rec-{i:02}-{}\n", "x".repeat(22));
            assert_eq!(line.len(), 30);
            writer.write_record(line.as_bytes());
            let total = total_managed_log_bytes(&logs_dir);
            assert!(
                total <= policy.total_size_cap_bytes,
                "after write {i}, total log bytes {total} exceeded cap {}",
                policy.total_size_cap_bytes
            );
        }
        writer.flush();
        assert!(logs_dir.join(LOG_FILE_NAME).is_file());
    }

    #[test]
    fn rolling_writer_preserves_newest_archives_after_pruning_frees_earlier_suffixes() {
        let dir = tempfile::tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let (_date, clock) = test_clock("2026-12-31");

        // Each batch is 50 bytes -> triggers a rollover on every subsequent write.
        // Cap = 160B fits at most 2 archives (100B) + active file (50B) = 150B.
        let policy = RollingPolicy {
            max_history_days: 7,
            total_size_cap_bytes: 160,
            max_active_file_bytes: 60,
        };
        let writer = RollingLogWriter::open_with_policy(logs_dir.clone(), policy, clock).unwrap();

        for batch in 1..=5 {
            let line = format!("batch-{batch:02}-{}\n", "y".repeat(40));
            assert_eq!(line.len(), 50);
            writer.write_record(line.as_bytes());
            assert!(
                total_managed_log_bytes(&logs_dir) <= policy.total_size_cap_bytes,
                "cap exceeded at batch {batch}"
            );
        }
        writer.flush();

        // After 5 batches (4 rollovers), active has batch-05 and the two retained archives must
        // be the newest two (batch-03 and batch-04), never losing batch-04 to a reused seq=0 name.
        assert!(
            fs::read_to_string(logs_dir.join(LOG_FILE_NAME))
                .unwrap()
                .contains("batch-05")
        );
        let mut retained_archives: Vec<(u32, String)> = fs::read_dir(&logs_dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let (_, seq) = parse_rotated_archive_name(&name)?;
                let content = fs::read_to_string(entry.path()).unwrap();
                Some((seq, content))
            })
            .collect();
        retained_archives.sort_by_key(|(seq, _)| *seq);

        assert_eq!(retained_archives.len(), 2);
        assert!(
            retained_archives[0].1.contains("batch-03"),
            "expected batch-03 in oldest retained archive, got {:?}",
            retained_archives
        );
        assert!(
            retained_archives[1].1.contains("batch-04"),
            "expected batch-04 in newest retained archive, got {:?}",
            retained_archives
        );
    }

    #[test]
    fn startup_failure_log_appends_and_preserves_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let logs_dir = dir.path().join("logs");

        let first = write_startup_failure_log(&logs_dir, "first failure").unwrap();
        let second = write_startup_failure_log(&logs_dir, "second failure").unwrap();
        assert_eq!(first, second);
        assert_eq!(first, logs_dir.join(STARTUP_FAILURE_LOG_FILE_NAME));

        let content = fs::read_to_string(&first).unwrap();
        assert!(content.contains("first failure"));
        assert!(content.contains("second failure"));

        // Pruning rotated logs must never delete `startup-failure.log`.
        prune_rotated_logs(&logs_dir, "2026-12-31", 0, RollingPolicy::default());
        assert!(first.is_file());
    }

    #[test]
    fn archive_name_parser_matches_kotlin_daily_and_intraday_patterns() {
        assert_eq!(
            parse_rotated_archive_name("crosspaste.log.2026-12-31.log"),
            Some(("2026-12-31", 0))
        );
        assert_eq!(
            parse_rotated_archive_name("crosspaste.log.2026-12-31.2.log"),
            Some(("2026-12-31", 2))
        );
        assert_eq!(parse_rotated_archive_name("crosspaste.log"), None);
        assert_eq!(parse_rotated_archive_name("startup-failure.log"), None);
        assert_eq!(
            parse_rotated_archive_name("crosspaste.log.not-a-date.log"),
            None
        );
    }

    #[test]
    fn build_targets_promotes_crosspaste_and_mdns_in_debug_mode_without_noisy_deps() {
        let info = build_targets(false);
        assert!(!info.would_enable("crosspaste_app::sync", &tracing::Level::DEBUG));
        assert!(info.would_enable("crosspaste_app::sync", &tracing::Level::INFO));
        assert!(!info.would_enable("mdns_sd::service", &tracing::Level::INFO));
        assert!(info.would_enable("mdns_sd::service", &tracing::Level::WARN));
        assert!(!info.would_enable("hyper::proto", &tracing::Level::INFO));

        let debug = build_targets(true);
        assert!(debug.would_enable("crosspaste_app::sync", &tracing::Level::DEBUG));
        assert!(debug.would_enable(SHELL_LOG_TARGET, &tracing::Level::DEBUG));
        assert!(debug.would_enable("mdns_sd::service", &tracing::Level::DEBUG));
        assert!(!debug.would_enable("hyper::proto", &tracing::Level::DEBUG));
        assert!(debug.would_enable("hyper::proto", &tracing::Level::WARN));
    }
}
