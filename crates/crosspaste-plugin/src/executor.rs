//! Port of Kotlin `com.crosspaste.plugin.ProcessPluginExecutor`.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::path::is_inside;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::repository::PluginSource;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_PIPE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_STDOUT_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Result of one plugin process execution.
///
/// `exit_code` is `None` when the run hit the timeout (or was cancelled on shutdown) and the
/// process tree was killed. `stdout_truncated` means stdout went past the size limit, so `stdout`
/// holds only its prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginProcessResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub cancelled: bool,
}

/// Runs one plugin command per call: argv without a shell, the plugin directory as working
/// directory, `input` as UTF-8 on stdin, stdout decoded as UTF-8. On timeout or cancellation the
/// process group is killed.
#[derive(Debug, Clone)]
pub struct ProcessPluginExecutor {
    pub extra_path_dirs: Vec<String>,
    pub timeout: Duration,
    pub pipe_drain_timeout: Duration,
}

impl Default for ProcessPluginExecutor {
    fn default() -> Self {
        Self {
            extra_path_dirs: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            pipe_drain_timeout: DEFAULT_PIPE_DRAIN_TIMEOUT,
        }
    }
}

impl ProcessPluginExecutor {
    pub fn new(extra_path_dirs: Vec<String>) -> Self {
        Self {
            extra_path_dirs,
            ..Self::default()
        }
    }

    pub async fn execute(
        &self,
        directory: &Path,
        command: &[String],
        input: &str,
        language: &str,
        cli_binary_path: Option<&str>,
        action: Option<&str>,
    ) -> std::io::Result<PluginProcessResult> {
        self.execute_cancellable(
            directory,
            PluginSource::UserInstalled,
            command,
            input,
            language,
            cli_binary_path,
            action,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_cancellable(
        &self,
        directory: &Path,
        source: PluginSource,
        command: &[String],
        input: &str,
        language: &str,
        cli_binary_path: Option<&str>,
        action: Option<&str>,
        mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> std::io::Result<PluginProcessResult> {
        if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Ok(PluginProcessResult {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                stdout_truncated: false,
                cancelled: true,
            });
        }

        require_real_plugin_directory(directory)?;
        let resolved = resolve_plugin_command_spec(directory, command, source)?;

        let mut env: HashMap<String, String> = std::env::vars().collect();
        configure_plugin_environment(
            &mut env,
            cli_binary_path,
            language,
            action,
            &self.extra_path_dirs,
        );

        let mut cmd = Command::new(&resolved.program);
        #[cfg(unix)]
        if let Some(arg0) = &resolved.invocation_arg0 {
            cmd.arg0(arg0);
        }
        cmd.args(&resolved.args)
            .current_dir(directory)
            .env_clear()
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        {
            // Place the plugin in its own process group so timeout/cancellation kills the entire
            // process tree, matching Kotlin `killProcessTree`.
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;
        let pid = child.id();

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdin_pipe = child.stdin.take();

        let stdout_capture = Arc::new(PipeCapture::new(MAX_STDOUT_BYTES));
        let stderr_capture = Arc::new(PipeCapture::new(MAX_STDERR_BYTES));

        let mut stdout_task = stdout_pipe.map(|pipe| {
            let capture = stdout_capture.clone();
            tokio::spawn(async move {
                let _ = capture.drain_async(pipe).await;
            })
        });
        let mut stderr_task = stderr_pipe.map(|pipe| {
            let capture = stderr_capture.clone();
            tokio::spawn(async move {
                let _ = capture.drain_async(pipe).await;
            })
        });
        let input_bytes = input.as_bytes().to_vec();
        let mut stdin_task = stdin_pipe.map(|mut pipe| {
            tokio::spawn(async move {
                // A plugin may exit without reading its input; broken pipe is expected.
                let _ = pipe.write_all(&input_bytes).await;
                let _ = pipe.shutdown().await;
            })
        });

        enum WaitOutcome {
            Exited(std::io::Result<std::process::ExitStatus>),
            TimedOut,
            Cancelled,
        }

        let wait_outcome = tokio::select! {
            biased;
            _ = async {
                match cancel_rx.as_mut() {
                    Some(rx) => {
                        loop {
                            if *rx.borrow() {
                                break;
                            }
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    }
                    None => std::future::pending::<()>().await,
                }
            } => WaitOutcome::Cancelled,
            res = tokio::time::timeout(self.timeout, child.wait()) => match res {
                Ok(status) => WaitOutcome::Exited(status),
                Err(_) => WaitOutcome::TimedOut,
            },
        };

        match wait_outcome {
            WaitOutcome::Exited(Ok(status)) => {
                // A grandchild that inherited the pipes can keep them open after the plugin exits;
                // wait up to `pipe_drain_timeout`, then abort any still-open drain tasks so they
                // release their pipe file descriptors and capture buffers immediately.
                let drain_result = tokio::time::timeout(self.pipe_drain_timeout, async {
                    if let Some(task) = stdout_task.as_mut() {
                        let _ = task.await;
                    }
                    stdout_task = None;
                    if let Some(task) = stderr_task.as_mut() {
                        let _ = task.await;
                    }
                    stderr_task = None;
                })
                .await;
                if drain_result.is_err() {
                    abort_and_reap(stdout_task.take()).await;
                    abort_and_reap(stderr_task.take()).await;
                }
                abort_and_reap(stdin_task.take()).await;
                Ok(PluginProcessResult {
                    exit_code: Some(status.code().unwrap_or(-1)),
                    stdout: decode_plugin_output(&stdout_capture.bytes()),
                    stderr: decode_plugin_output(&stderr_capture.bytes()),
                    stdout_truncated: stdout_capture.is_truncated(),
                    cancelled: false,
                })
            }
            WaitOutcome::Exited(Err(error)) => {
                kill_process_tree(&mut child, pid).await;
                abort_and_reap(stdout_task.take()).await;
                abort_and_reap(stderr_task.take()).await;
                abort_and_reap(stdin_task.take()).await;
                Err(error)
            }
            WaitOutcome::TimedOut => {
                kill_process_tree(&mut child, pid).await;
                abort_and_reap(stdout_task.take()).await;
                abort_and_reap(stderr_task.take()).await;
                abort_and_reap(stdin_task.take()).await;
                Ok(PluginProcessResult {
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    stdout_truncated: false,
                    cancelled: false,
                })
            }
            WaitOutcome::Cancelled => {
                kill_process_tree(&mut child, pid).await;
                abort_and_reap(stdout_task.take()).await;
                abort_and_reap(stderr_task.take()).await;
                abort_and_reap(stdin_task.take()).await;
                Ok(PluginProcessResult {
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    stdout_truncated: false,
                    cancelled: true,
                })
            }
        }
    }
}

async fn abort_and_reap(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
}

async fn kill_process_tree(child: &mut Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        crosspaste_platform::process::kill_process_group(pid);
    }
    #[cfg(windows)]
    if let Some(pid) = pid
        && pid > 0
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut kill_cmd = Command::new("taskkill");
        kill_cmd
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if let Ok(mut killer) = kill_cmd.spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(2), killer.wait()).await;
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;

    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

/// Reads a pipe to EOF, keeping at most `limit` bytes. Reading continues past the limit so a
/// chatty plugin never blocks on a full pipe, and what was kept stays readable while draining.
pub struct PipeCapture {
    limit: usize,
    buffer: Mutex<Vec<u8>>,
    truncated: AtomicBool,
}

impl PipeCapture {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            buffer: Mutex::new(Vec::new()),
            truncated: AtomicBool::new(false),
        }
    }

    pub fn is_truncated(&self) -> bool {
        self.truncated.load(Ordering::Acquire)
    }

    pub fn push_chunk(&self, chunk: &[u8]) {
        let mut buf = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let remaining = self.limit.saturating_sub(buf.len());
        let kept = chunk.len().min(remaining);
        if kept > 0 {
            buf.extend_from_slice(&chunk[..kept]);
        }
        if kept < chunk.len() {
            self.truncated.store(true, Ordering::Release);
        }
    }

    pub async fn drain_async<R: AsyncRead + Unpin>(&self, mut reader: R) -> std::io::Result<()> {
        let mut chunk = [0u8; 8192];
        loop {
            let read = reader.read(&mut chunk).await?;
            if read == 0 {
                break;
            }
            self.push_chunk(&chunk[..read]);
        }
        Ok(())
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Returns `<Bundle>.app/Contents` when `directory` is a plugin folder nested directly inside
/// a macOS application bundle's read-only plugins directory
/// (`<Bundle>.app/Contents/Resources/plugins/<plugin>`).
pub(crate) fn macos_app_bundle_contents_root(directory: &Path) -> Option<PathBuf> {
    let plugins_dir = directory.parent()?;
    if !plugins_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("plugins"))
    {
        return None;
    }
    let resources_dir = plugins_dir.parent()?;
    if !resources_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("Resources"))
    {
        return None;
    }
    let contents_dir = resources_dir.parent()?;
    if !contents_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
    {
        return None;
    }
    let app_bundle = contents_dir.parent()?;
    let bundle_name = app_bundle.file_name().and_then(|n| n.to_str())?;
    if bundle_name.len() > ".app".len() && bundle_name.to_ascii_lowercase().ends_with(".app") {
        Some(contents_dir.to_path_buf())
    } else {
        None
    }
}

/// Returns `true` when `directory` + `source` qualifies for macOS Apple TN2206 app-bundle helper
/// parent traversal (confined strictly inside `<Bundle>.app/Contents`).
pub(crate) fn allows_macos_bundle_parent_traversal(directory: &Path, source: PluginSource) -> bool {
    source == PluginSource::AppBundled && macos_app_bundle_contents_root(directory).is_some()
}

/// Returns the containment boundary that relative executable commands from `directory` must stay
/// strictly inside.
///
/// - User-installed plugins and non-`.app` bundled plugins are strictly confined to `directory`.
/// - App-bundled macOS plugins living under `<Bundle>.app/Contents/Resources/plugins/<plugin>` may
///   resolve `..` relative helper paths (such as
///   `../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse` per Apple TN2206 nested code
///   signing) as long as the resolved path remains strictly inside `<Bundle>.app/Contents`.
pub fn allowed_command_root(directory: &Path, source: PluginSource) -> PathBuf {
    if source == PluginSource::AppBundled
        && let Some(contents_root) = macos_app_bundle_contents_root(directory)
    {
        return contents_root;
    }
    directory.to_path_buf()
}

fn normalize_lexical_base(path: &Path) -> Result<(Vec<Component<'_>>, Vec<String>), String> {
    let mut prefix_and_root = Vec::new();
    let mut normals: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => prefix_and_root.push(comp),
            Component::CurDir => {}
            Component::ParentDir => {
                if normals.pop().is_none() {
                    return Err(format!(
                        "plugin directory '{}' traverses above root",
                        path.display()
                    ));
                }
            }
            Component::Normal(seg) => {
                normals.push(seg.to_string_lossy().into_owned());
            }
        }
    }
    Ok((prefix_and_root, normals))
}

fn build_lexical_path(prefix_and_root: &[Component<'_>], normals: &[String]) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in prefix_and_root {
        out.push(comp.as_os_str());
    }
    for seg in normals {
        out.push(seg);
    }
    out
}

fn resolve_lexical_relative_path(
    directory: &Path,
    segments: &[String],
    allowed_root: &Path,
    executable_display: &str,
) -> Result<PathBuf, String> {
    let (root_prefix, root_normals) = normalize_lexical_base(allowed_root)?;
    let (dir_prefix, mut candidate_normals) = normalize_lexical_base(directory)?;
    if root_prefix != dir_prefix {
        return Err("plugin directory root mismatch".to_owned());
    }
    for segment in segments {
        if segment == ".." {
            if candidate_normals.pop().is_none() {
                return Err(format!(
                    "relative plugin command '{executable_display}' traverses above filesystem root"
                ));
            }
        } else {
            candidate_normals.push(segment.clone());
        }
    }
    let lexical_within = candidate_normals.len() > root_normals.len()
        && candidate_normals
            .iter()
            .zip(root_normals.iter())
            .all(|(c, r)| {
                if cfg!(any(windows, target_os = "macos")) {
                    c.eq_ignore_ascii_case(r)
                } else {
                    c == r
                }
            });
    if !lexical_within {
        return Err(format!(
            "relative plugin command '{executable_display}' escapes allowed root '{}'",
            allowed_root.display()
        ));
    }
    Ok(build_lexical_path(&dir_prefix, &candidate_normals))
}

/// Lexical classification of a manifest's `command[0]` executable string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandExecutableKind {
    /// Bare executable name resolved on `PATH` (e.g. `python3`, `powershell`).
    Bare,
    /// Absolute POSIX path (e.g. `/usr/bin/osascript`, `/bin/sh`).
    AbsoluteUnix,
    /// Absolute Windows drive path (e.g. `C:\Windows\System32\cmd.exe`).
    AbsoluteWindows,
    /// Normalized relative path segments (may include `".."` only when macOS app-bundle helper
    /// traversal is explicitly enabled).
    Relative(Vec<String>),
}

/// Validates and classifies `executable` (`command[0]`) lexically so both manifest validation and
/// execution enforce the exact same boundary:
/// - Rejects empty/blank strings, leading/trailing whitespace, control characters, `.`/`..`,
///   any `..` traversal segment, UNC/device/double-slash paths (`\\...`, `//...`), Windows
///   rooted-relative (`\...`) and drive-relative (`C:foo`) paths, trailing separators, and
///   colons outside a Windows drive prefix.
/// - Preserves bare `PATH` commands, local absolute paths, and clean relative paths inside the
///   plugin directory.
pub(crate) fn classify_command_executable_with_options(
    executable: &str,
    allow_parent_traversal: bool,
) -> Result<CommandExecutableKind, String> {
    if executable.is_empty() || executable.trim().is_empty() {
        return Err("command executable is empty".to_owned());
    }
    if executable.trim() != executable {
        return Err("command executable must not have leading or trailing whitespace".to_owned());
    }
    if executable.chars().any(char::is_control) {
        return Err("command executable must not contain control characters".to_owned());
    }
    if executable.starts_with("\\\\") || executable.starts_with("//") {
        return Err("UNC and device paths are not allowed as command executable".to_owned());
    }

    let bytes = executable.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if has_drive_prefix {
        if !bytes.get(2).is_some_and(|b| *b == b'\\' || *b == b'/') {
            return Err("drive-relative command paths are not allowed".to_owned());
        }
        if executable.ends_with(['/', '\\']) {
            return Err("command executable must refer to a file, not a directory".to_owned());
        }
        let rest = &executable[3..];
        let mut has_normal = false;
        for segment in rest.split(['/', '\\']) {
            if segment == ".." {
                return Err("command executable must not contain '..' path segments".to_owned());
            }
            if segment.contains(':') {
                return Err(
                    "command executable must not contain ':' outside drive prefix".to_owned(),
                );
            }
            if !segment.is_empty() && segment != "." {
                has_normal = true;
            }
        }
        if !has_normal {
            return Err("command executable has no file component".to_owned());
        }
        return Ok(CommandExecutableKind::AbsoluteWindows);
    }

    if let Some(rest) = executable.strip_prefix('/') {
        if executable.ends_with('/') {
            return Err("command executable must refer to a file, not a directory".to_owned());
        }
        if executable.contains('\\') {
            return Err("POSIX absolute command executable must not contain '\\'".to_owned());
        }
        let mut has_normal = false;
        for segment in rest.split('/') {
            if segment == ".." {
                return Err("command executable must not contain '..' path segments".to_owned());
            }
            if !segment.is_empty() && segment != "." {
                has_normal = true;
            }
        }
        if !has_normal {
            return Err("command executable has no file component".to_owned());
        }
        return Ok(CommandExecutableKind::AbsoluteUnix);
    }

    if executable.starts_with('\\') {
        return Err("rooted relative command paths are not allowed".to_owned());
    }

    if executable == "." || executable == ".." {
        return Err("relative directory reference is not a valid command executable".to_owned());
    }

    if executable.contains('/') || executable.contains('\\') {
        if executable.ends_with(['/', '\\']) {
            return Err("relative command executable must refer to a file".to_owned());
        }
        let mut segments = Vec::new();
        let mut saw_normal = false;
        let mut last_was_parent = false;
        for segment in executable.split(['/', '\\']) {
            if segment == ".." {
                if !allow_parent_traversal {
                    return Err(
                        "relative command executable must not traverse outside plugin directory"
                            .to_owned(),
                    );
                }
                segments.push("..".to_owned());
                last_was_parent = true;
                continue;
            }
            if segment.contains(':') {
                return Err("relative command executable must not contain ':'".to_owned());
            }
            if !segment.is_empty() && segment != "." {
                segments.push(segment.to_owned());
                saw_normal = true;
                last_was_parent = false;
            }
        }
        if !saw_normal || last_was_parent {
            return Err("relative command executable has no file component".to_owned());
        }
        return Ok(CommandExecutableKind::Relative(segments));
    }

    if executable.contains(':') {
        return Err("bare command executable must not contain ':'".to_owned());
    }

    Ok(CommandExecutableKind::Bare)
}

#[cfg(windows)]
pub(crate) fn is_symlink_or_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    // FILE_ATTRIBUTE_REPARSE_POINT covers NTFS junctions as well as symbolic links.
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
pub(crate) fn is_symlink_or_reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.is_symlink()
}

/// Ensures `directory` is an existing, real (non-symlink / non-reparse-point) directory.
pub(crate) fn require_real_plugin_directory(directory: &Path) -> std::io::Result<()> {
    let clean_dir = match (directory.parent(), directory.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => directory.to_path_buf(),
    };
    let meta = std::fs::symlink_metadata(&clean_dir)?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "plugin directory must not be a symbolic link",
        ));
    }
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "plugin path is not a directory",
        ));
    }
    Ok(())
}

pub(crate) struct ResolvedPluginCommand {
    pub(crate) program: String,
    #[cfg(unix)]
    pub(crate) invocation_arg0: Option<String>,
    pub(crate) args: Vec<String>,
}

/// Validates a manifest's `command` lexically and (for relative paths) checks lexical + symlink
/// containment inside [`allowed_command_root`] without requiring the target binary to exist yet
/// during background repository scanning.
pub(crate) fn validate_plugin_command_boundary(
    directory: &Path,
    command: &[String],
    source: PluginSource,
) -> Result<(), String> {
    let Some((executable, _)) = command.split_first() else {
        return Err("plugin command is empty".to_owned());
    };
    let allow_parent = allows_macos_bundle_parent_traversal(directory, source);
    let kind = classify_command_executable_with_options(executable, allow_parent)?;
    if let CommandExecutableKind::Relative(segments) = kind {
        let allowed_root = allowed_command_root(directory, source);
        let normalized_candidate =
            resolve_lexical_relative_path(directory, &segments, &allowed_root, executable)?;
        if !is_inside(&normalized_candidate, &allowed_root)
            || is_inside(&allowed_root, &normalized_candidate)
        {
            return Err(format!(
                "relative plugin command '{executable}' resolves outside allowed root '{}'",
                allowed_root.display()
            ));
        }
    }
    Ok(())
}

/// A relative executable containing a path separator (`./tool`, `bin\tool.exe`, or macOS
/// app-bundled `../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse`) resolves strictly
/// inside [`allowed_command_root`] (blocking traversal and symlink escapes); bare names
/// (`powershell`) keep `PATH` lookup; absolute local paths (`/usr/bin/osascript`) are left for
/// the OS.
pub fn resolve_plugin_command(
    directory: &Path,
    command: &[String],
    source: PluginSource,
) -> std::io::Result<Vec<String>> {
    let spec = resolve_plugin_command_spec(directory, command, source)?;
    let mut out = Vec::with_capacity(1 + spec.args.len());
    out.push(spec.program);
    out.extend(spec.args);
    Ok(out)
}

pub(crate) fn resolve_plugin_command_spec(
    directory: &Path,
    command: &[String],
    source: PluginSource,
) -> std::io::Result<ResolvedPluginCommand> {
    let Some((executable, rest)) = command.split_first() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "plugin command is empty",
        ));
    };

    let allow_parent = allows_macos_bundle_parent_traversal(directory, source);
    let kind = classify_command_executable_with_options(executable, allow_parent)
        .map_err(|reason| std::io::Error::new(std::io::ErrorKind::InvalidInput, reason))?;

    #[cfg(unix)]
    let mut invocation_arg0 = None;

    let program = match kind {
        CommandExecutableKind::Bare => executable.clone(),
        CommandExecutableKind::AbsoluteUnix => {
            if !cfg!(unix) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "POSIX absolute command path is not valid on this platform",
                ));
            }
            executable.clone()
        }
        CommandExecutableKind::AbsoluteWindows => {
            if !cfg!(windows) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Windows drive command path is not valid on this platform",
                ));
            }
            executable.clone()
        }
        CommandExecutableKind::Relative(segments) => {
            require_real_plugin_directory(directory)?;
            let allowed_root = allowed_command_root(directory, source);
            let lexical_invocation =
                resolve_lexical_relative_path(directory, &segments, &allowed_root, executable)
                    .map_err(|reason| {
                        std::io::Error::new(std::io::ErrorKind::InvalidInput, reason)
                    })?;
            let canonical_allowed_root = std::fs::canonicalize(&allowed_root)?;
            let canonical_dir = std::fs::canonicalize(directory)?;
            let candidate = resolve_lexical_relative_path(
                &canonical_dir,
                &segments,
                &canonical_allowed_root,
                executable,
            )
            .map_err(|reason| std::io::Error::new(std::io::ErrorKind::PermissionDenied, reason))?;
            let canonical_exec =
                resolve_existing_relative_executable(&canonical_allowed_root, &candidate)?;
            #[cfg(unix)]
            {
                invocation_arg0 = Some(lexical_invocation.to_string_lossy().into_owned());
            }
            #[cfg(not(unix))]
            let _ = lexical_invocation;
            format_resolved_executable_path(&canonical_exec)
        }
    };

    Ok(ResolvedPluginCommand {
        program,
        #[cfg(unix)]
        invocation_arg0,
        args: rest.to_vec(),
    })
}

fn canonicalize_contained_file(canonical_dir: &Path, target: &Path) -> std::io::Result<PathBuf> {
    let canonical_target = std::fs::canonicalize(target)?;
    if !canonical_target.starts_with(canonical_dir) || canonical_target == canonical_dir {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "plugin executable resolves outside plugin directory",
        ));
    }
    if !std::fs::metadata(&canonical_target)?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "plugin executable is not a regular file",
        ));
    }
    Ok(canonical_target)
}

fn resolve_existing_relative_executable(
    canonical_dir: &Path,
    candidate: &Path,
) -> std::io::Result<PathBuf> {
    match canonicalize_contained_file(canonical_dir, candidate) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(windows)]
            {
                if let Some(found) = resolve_windows_pathext_candidate(canonical_dir, candidate)? {
                    return Ok(found);
                }
            }
            // Check whether an existing intermediate parent component is a symlink escaping
            // `canonical_dir` so escapes are never masked as `NotFound`.
            let mut ancestor = candidate.parent();
            while let Some(dir) = ancestor {
                if dir == canonical_dir {
                    break;
                }
                if let Ok(canonical_ancestor) = std::fs::canonicalize(dir) {
                    if !canonical_ancestor.starts_with(canonical_dir) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "plugin executable resolves outside plugin directory",
                        ));
                    }
                    break;
                }
                ancestor = dir.parent();
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn resolve_windows_pathext_candidate(
    canonical_dir: &Path,
    candidate: &Path,
) -> std::io::Result<Option<PathBuf>> {
    let raw_pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let extensions: Vec<String> = raw_pathext
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            if ext.starts_with('.') {
                ext.to_owned()
            } else {
                format!(".{ext}")
            }
        })
        .collect();
    let candidate_str = candidate.to_string_lossy();
    let candidate_bytes = candidate_str.as_bytes();
    let has_exec_ext = extensions.iter().any(|ext| {
        let ext_bytes = ext.as_bytes();
        candidate_bytes.len() >= ext_bytes.len()
            && candidate_bytes[candidate_bytes.len() - ext_bytes.len()..]
                .eq_ignore_ascii_case(ext_bytes)
    });
    if has_exec_ext {
        return Ok(None);
    }
    for ext in &extensions {
        let mut os = candidate.as_os_str().to_os_string();
        os.push(ext);
        let with_ext = PathBuf::from(os);
        match canonicalize_contained_file(canonical_dir, &with_ext) {
            Ok(path) => return Ok(Some(path)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn format_resolved_executable_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        let bytes = stripped.as_bytes();
        let is_drive_path = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if is_drive_path && stripped.encode_utf16().count() < 260 {
            return stripped.to_owned();
        }
    }
    raw.into_owned()
}

#[cfg(not(windows))]
fn format_resolved_executable_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Safe cross-platform host environment variables allowed to propagate into plugin subprocesses.
/// Everything outside this allowlist (plus POSIX `LC_*`)—including cloud/API credentials, SSH/GPG
/// agent sockets, dynamic-linker/runtime injection hooks (`LD_*`, `DYLD_*`, `NODE_OPTIONS`,
/// `PYTHONPATH`), JVM launcher vars, and internal `CROSSPASTE_*` flags—is stripped.
const ALLOWED_INHERITED_ENV_VARS: &[&str] = &[
    // Core POSIX / cross-platform execution & locale
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TMP",
    "TEMP",
    "TZ",
    "LANG",
    "LANGUAGE",
    "TERM",
    "COLORTERM",
    "NO_COLOR",
    // Network proxy & CA trust configuration
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "FTP_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
    // macOS / Linux desktop session & XDG base directories
    "__CF_USER_TEXT_ENCODING",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_DESKTOP",
    "XDG_CURRENT_DESKTOP",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "QT_SCALE_FACTOR",
    // Windows runtime & shell essentials (PowerShell, .NET, Win32, cmd)
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "OS",
    "SYSTEMDRIVE",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "USERNAME",
    "USERDOMAIN",
    "USERDOMAIN_ROAMINGPROFILE",
    "COMPUTERNAME",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "PSMODULEPATH",
    // CrossPaste isolated-instance discovery for `$CROSSPASTE_CLI`
    "CROSSPASTE_USER_DATA_DIR",
];

fn is_allowed_inherited_env_var(key: &str) -> bool {
    if ALLOWED_INHERITED_ENV_VARS
        .iter()
        .any(|allowed| key.eq_ignore_ascii_case(allowed))
    {
        return true;
    }
    if let Some(suffix) = key.strip_prefix("LC_") {
        return !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    }
    false
}

/// Filters the inherited host environment down to a safe cross-platform allowlist (stripping
/// credentials, agent sockets, runtime-injection hooks, and JVM launcher variables), appends
/// `extra_path_dirs` once after inherited `PATH`, sets `PYTHONIOENCODING=utf-8` and
/// `CROSSPASTE_LANGUAGE`, and sets or removes `CROSSPASTE_ACTION` and `CROSSPASTE_CLI`.
pub fn configure_plugin_environment(
    env: &mut HashMap<String, String>,
    cli_binary_path: Option<&str>,
    language: &str,
    action: Option<&str>,
    extra_path_dirs: &[String],
) {
    env.retain(|k, _| is_allowed_inherited_env_var(k));
    if !extra_path_dirs.is_empty() {
        let path_key = env
            .keys()
            .find(|k| k.eq_ignore_ascii_case("PATH"))
            .cloned()
            .unwrap_or_else(|| "PATH".to_owned());
        let sep = if cfg!(windows) { ';' } else { ':' };
        let mut path_dirs: Vec<String> = env
            .get(&path_key)
            .map(|value| {
                value
                    .split(sep)
                    .filter(|segment| !segment.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        for dir in extra_path_dirs {
            if !path_dirs.iter().any(|existing| existing == dir) {
                path_dirs.push(dir.clone());
            }
        }
        let sep_str = sep.to_string();
        env.insert(path_key, path_dirs.join(&sep_str));
    }
    env.insert("PYTHONIOENCODING".to_owned(), "utf-8".to_owned());
    env.insert("CROSSPASTE_LANGUAGE".to_owned(), language.to_owned());
    if let Some(action) = action {
        env.insert("CROSSPASTE_ACTION".to_owned(), action.to_owned());
    } else {
        env.remove("CROSSPASTE_ACTION");
    }
    if let Some(cli) = cli_binary_path {
        env.insert("CROSSPASTE_CLI".to_owned(), cli.to_owned());
    } else {
        env.remove("CROSSPASTE_CLI");
    }
}

/// UTF-8 without the BOM Windows PowerShell likes to emit, with CRLF normalized to LF.
pub fn decode_plugin_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{FEFF}')
        .unwrap_or(text.as_ref())
        .replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn relative_executables_with_separator_resolve_strictly_inside_plugin_directory() {
        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("demo");
        std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();
        std::fs::write(plugin_dir.join("bin/tool"), "#!/bin/sh\n").unwrap();
        std::fs::write(plugin_dir.join("tool"), "#!/bin/sh\n").unwrap();

        let canonical_dir = std::fs::canonicalize(&plugin_dir).unwrap();
        let expected_bin = format_resolved_executable_path(&canonical_dir.join("bin/tool"));
        let expected_root = format_resolved_executable_path(&canonical_dir.join("tool"));

        assert_eq!(
            resolve_plugin_command(
                &plugin_dir,
                &["bin/tool".into(), "run.sh".into()],
                PluginSource::UserInstalled
            )
            .unwrap(),
            vec![expected_bin, "run.sh".to_owned()]
        );
        assert_eq!(
            resolve_plugin_command(&plugin_dir, &["./tool".into()], PluginSource::UserInstalled)
                .unwrap(),
            vec![expected_root]
        );
    }

    #[test]
    fn relative_command_rejects_traversal_unc_drive_relative_and_control_chars() {
        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("demo");
        std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();
        std::fs::write(temp.path().join("outside"), "#!/bin/sh\n").unwrap();

        for bad in [
            "",
            "   ",
            ".",
            "..",
            "./",
            "./.",
            "../outside",
            "..\\outside",
            "bin/../../outside",
            "bin\\..\\..\\outside",
            "bin/../tool",
            "\\Windows\\System32\\cmd.exe",
            "C:bin\\tool.exe",
            "C:tool.exe",
            "\\\\attacker\\share\\evil.exe",
            "//attacker/share/evil.exe",
            "\\\\?\\C:\\Windows\\cmd.exe",
            "\\\\.\\pipe\\evil",
            "bin/tool/",
            "bin/tool\0evil",
            "bin/tool\nevil",
            " ./tool",
            "./tool ",
            "tool.exe:ads",
        ] {
            let err =
                resolve_plugin_command(&plugin_dir, &[bad.to_owned()], PluginSource::UserInstalled)
                    .expect_err(&format!("expected rejected command: {bad:?}"));
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidInput,
                "command={bad:?}, err={err:?}"
            );
        }

        // A directory inside the plugin dir is not a valid executable file.
        let err =
            resolve_plugin_command(&plugin_dir, &["./bin".into()], PluginSource::UserInstalled)
                .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn relative_command_blocks_symlink_escapes_and_allows_internal_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("demo");
        let outside_dir = temp.path().join("outside");
        std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let outside_bin = outside_dir.join("evil.sh");
        std::fs::write(&outside_bin, "#!/bin/sh\necho pwn\n").unwrap();
        let inside_bin = plugin_dir.join("bin/real.sh");
        std::fs::write(&inside_bin, "#!/bin/sh\necho ok\n").unwrap();

        // Direct symlink to a file outside the plugin directory -> rejected.
        std::os::unix::fs::symlink(&outside_bin, plugin_dir.join("escape-file")).unwrap();
        let err = resolve_plugin_command(
            &plugin_dir,
            &["./escape-file".into()],
            PluginSource::UserInstalled,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // Symlinked subdirectory pointing outside -> both existing and missing targets rejected.
        std::os::unix::fs::symlink(&outside_dir, plugin_dir.join("escape-dir")).unwrap();
        let err = resolve_plugin_command(
            &plugin_dir,
            &["escape-dir/evil.sh".into()],
            PluginSource::UserInstalled,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        let err = resolve_plugin_command(
            &plugin_dir,
            &["escape-dir/missing.sh".into()],
            PluginSource::UserInstalled,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // Symlinked plugin directory itself -> rejected.
        let link_plugin_dir = temp.path().join("linked-demo");
        std::os::unix::fs::symlink(&plugin_dir, &link_plugin_dir).unwrap();
        let err = resolve_plugin_command(
            &link_plugin_dir,
            &["bin/real.sh".into()],
            PluginSource::UserInstalled,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // Symlink whose canonical target stays strictly inside the plugin directory -> allowed,
        // and preserves the symlink's invocation path as `argv[0]` on Unix.
        std::os::unix::fs::symlink("bin/real.sh", plugin_dir.join("internal-link")).unwrap();
        let spec = resolve_plugin_command_spec(
            &plugin_dir,
            &["./internal-link".into()],
            PluginSource::UserInstalled,
        )
        .unwrap();
        assert_eq!(
            spec.program,
            std::fs::canonicalize(&inside_bin)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(
            spec.invocation_arg0.as_deref(),
            Some(plugin_dir.join("internal-link").to_string_lossy().as_ref())
        );
    }

    #[cfg(unix)]
    #[test]
    fn helper_print_arg0_when_invoked_by_executor() {
        if std::env::var("CROSSPASTE_ACTION").as_deref() == Ok("__print_arg0__") {
            let arg0 = std::env::args().next().unwrap_or_default();
            println!("EXECUTOR_ARG0={arg0}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_preserves_unix_arg0_for_internal_symlink_executable() {
        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("demo");
        std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();

        // Copy the locally compiled test binary into the plugin directory and invoke it through
        // an internal symlink so multicall binaries (e.g. `bin/tr -> ../busybox`) see their
        // symlink invocation name in `argv[0]` while still executing the canonical target.
        let real_bin = plugin_dir.join("real_bin");
        std::fs::copy(std::env::current_exe().unwrap(), &real_bin).unwrap();
        let symlink_path = plugin_dir.join("bin/alias_bin");
        std::os::unix::fs::symlink("../real_bin", &symlink_path).unwrap();

        let executor = ProcessPluginExecutor::default();
        let result = executor
            .execute(
                &plugin_dir,
                &[
                    "./bin/alias_bin".into(),
                    "--exact".into(),
                    "executor::tests::helper_print_arg0_when_invoked_by_executor".into(),
                    "--nocapture".into(),
                ],
                "",
                "en",
                None,
                Some("__print_arg0__"),
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0), "stderr={}", result.stderr);
        let expected_line = format!("EXECUTOR_ARG0={}", symlink_path.to_string_lossy());
        assert!(
            result.stdout.lines().any(|line| line == expected_line),
            "expected `{expected_line}` in stdout:\n{}",
            result.stdout
        );
    }

    #[test]
    fn bare_and_absolute_executables_are_left_for_os_to_resolve() {
        let plugin_dir = PathBuf::from("/tmp/plugins/demo");
        assert_eq!(
            resolve_plugin_command(
                &plugin_dir,
                &["powershell".into(), "-File".into(), "run.ps1".into()],
                PluginSource::UserInstalled
            )
            .unwrap(),
            vec!["powershell", "-File", "run.ps1"]
        );
        #[cfg(unix)]
        assert_eq!(
            resolve_plugin_command(
                &plugin_dir,
                &["/bin/sh".into(), "run.sh".into()],
                PluginSource::UserInstalled
            )
            .unwrap(),
            vec!["/bin/sh", "run.sh"]
        );
        #[cfg(windows)]
        assert_eq!(
            resolve_plugin_command(
                &plugin_dir,
                &[r"C:\Windows\System32\cmd.exe".into(), "/c".into()],
                PluginSource::UserInstalled
            )
            .unwrap(),
            vec![r"C:\Windows\System32\cmd.exe", "/c"]
        );
    }

    #[test]
    fn empty_command_returns_invalid_input_error() {
        let err = resolve_plugin_command(Path::new("/tmp"), &[], PluginSource::UserInstalled)
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn relative_parent_traversal_is_confined_to_macos_app_bundle_for_app_bundled_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let contents = tmp.path().join("CrossPaste.app/Contents");
        let app_plugin_dir = contents.join("Resources/plugins/com.crosspaste.mouse");
        let helper_bin = contents.join("Helpers/CrossMouse.app/Contents/MacOS/crossmouse");
        std::fs::create_dir_all(&app_plugin_dir).unwrap();
        std::fs::create_dir_all(helper_bin.parent().unwrap()).unwrap();
        std::fs::write(&helper_bin, "#!/bin/sh\n").unwrap();
        let helper_rel = "../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse";

        // App-bundled macOS plugin may reach Contents/Helpers inside the same .app bundle.
        let resolved = resolve_plugin_command(
            &app_plugin_dir,
            &[helper_rel.into(), "--host".into()],
            PluginSource::AppBundled,
        )
        .unwrap();
        assert_eq!(resolved.len(), 2);
        assert_eq!(
            resolved[0],
            format_resolved_executable_path(&std::fs::canonicalize(&helper_bin).unwrap())
        );
        assert_eq!(resolved[1], "--host");
        assert!(
            validate_plugin_command_boundary(
                &app_plugin_dir,
                &[helper_rel.into()],
                PluginSource::AppBundled,
            )
            .is_ok()
        );

        // Escaping past CrossPaste.app/Contents is strictly rejected even for AppBundled plugins.
        assert!(
            resolve_plugin_command(
                &app_plugin_dir,
                &["../../../../Other.app/Contents/MacOS/evil".into()],
                PluginSource::AppBundled
            )
            .is_err()
        );
        assert!(
            resolve_plugin_command(
                &app_plugin_dir,
                &["../../../Helpers/CrossMouse.app/Contents/MacOS/../../../../../evil".into()],
                PluginSource::AppBundled
            )
            .is_err()
        );

        // User-installed plugins can never traverse outside their own plugin directory even if
        // placed under a directory named `*.app/Contents/Resources/plugins`.
        assert!(
            resolve_plugin_command(
                &app_plugin_dir,
                &[helper_rel.into()],
                PluginSource::UserInstalled
            )
            .is_err()
        );
        assert!(
            resolve_plugin_command(
                Path::new("/tmp/plugins/com.crosspaste.mouse"),
                &["../other/tool".into()],
                PluginSource::AppBundled
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_inside_app_bundle_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside-bin");
        std::fs::write(&outside, "#!/bin/sh\n").unwrap();

        let contents = tmp.path().join("CrossPaste.app/Contents");
        let plugin_dir = contents.join("Resources/plugins/com.crosspaste.mouse");
        let helpers_dir = contents.join("Helpers");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&helpers_dir).unwrap();
        std::os::unix::fs::symlink(&outside, helpers_dir.join("escape")).unwrap();

        let err = resolve_plugin_command(
            &plugin_dir,
            &["../../../Helpers/escape".into()],
            PluginSource::AppBundled,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        let boundary_err = validate_plugin_command_boundary(
            &plugin_dir,
            &["../../../Helpers/escape".into()],
            PluginSource::AppBundled,
        )
        .unwrap_err();
        assert!(
            boundary_err.contains("outside allowed root"),
            "unexpected error: {boundary_err}"
        );
    }

    #[test]
    fn environment_allowlists_safe_vars_strips_secrets_and_injects_plugin_variables() {
        let mut env = HashMap::from([
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("HOME".to_owned(), "/Users/alice".to_owned()),
            ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
            ("LC_ALL".to_owned(), "en_US.UTF-8".to_owned()),
            ("https_proxy".to_owned(), "http://127.0.0.1:7890".to_owned()),
            ("NO_PROXY".to_owned(), "localhost,127.0.0.1".to_owned()),
            ("SSL_CERT_FILE".to_owned(), "/etc/ssl/cert.pem".to_owned()),
            ("SystemRoot".to_owned(), r"C:\Windows".to_owned()),
            ("PSModulePath".to_owned(), r"C:\Modules".to_owned()),
            (
                "DBUS_SESSION_BUS_ADDRESS".to_owned(),
                "unix:path=/run/user/1000/bus".to_owned(),
            ),
            (
                "XAUTHORITY".to_owned(),
                "/run/user/1000/gdm/Xauthority".to_owned(),
            ),
            ("XDG_SESSION_DESKTOP".to_owned(), "KDE".to_owned()),
            ("GDK_SCALE".to_owned(), "2".to_owned()),
            ("GDK_DPI_SCALE".to_owned(), "1.25".to_owned()),
            ("QT_SCALE_FACTOR".to_owned(), "1.5".to_owned()),
            (
                "CROSSPASTE_USER_DATA_DIR".to_owned(),
                "/tmp/crosspaste-dev".to_owned(),
            ),
            // Sensitive / unsafe variables that must never be inherited by plugins:
            (
                "AWS_SECRET_ACCESS_KEY".to_owned(),
                "super-secret-aws".to_owned(),
            ),
            ("GITHUB_TOKEN".to_owned(), "ghp_secret".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
            ("SSH_AUTH_SOCK".to_owned(), "/tmp/ssh-agent.sock".to_owned()),
            ("LD_PRELOAD".to_owned(), "/tmp/evil.so".to_owned()),
            (
                "DYLD_INSERT_LIBRARIES".to_owned(),
                "/tmp/evil.dylib".to_owned(),
            ),
            (
                "NODE_OPTIONS".to_owned(),
                "--require /tmp/evil.js".to_owned(),
            ),
            (
                "CROSSPASTE_DISABLE_AUTO_START_SYNC".to_owned(),
                "1".to_owned(),
            ),
            ("LC_evil".to_owned(), "bad".to_owned()),
            (
                "JAVA_MAIN_CLASS_123".to_owned(),
                "com.crosspaste.CrossPaste".to_owned(),
            ),
            (
                "JAVA_STARTED_ON_FIRST_THREAD_123".to_owned(),
                "1".to_owned(),
            ),
            ("CROSSPASTE_CLI".to_owned(), "stale".to_owned()),
        ]);

        configure_plugin_environment(
            &mut env,
            Some("/Applications/CrossPaste.app/Contents/bin/crosspaste"),
            "zh_hant",
            None,
            &[],
        );

        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/Users/alice"));
        assert_eq!(env.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(env.get("LC_ALL").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(
            env.get("https_proxy").map(String::as_str),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("localhost,127.0.0.1")
        );
        assert_eq!(
            env.get("SSL_CERT_FILE").map(String::as_str),
            Some("/etc/ssl/cert.pem")
        );
        assert_eq!(
            env.get("SystemRoot").map(String::as_str),
            Some(r"C:\Windows")
        );
        assert_eq!(
            env.get("PSModulePath").map(String::as_str),
            Some(r"C:\Modules")
        );
        assert_eq!(
            env.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str),
            Some("unix:path=/run/user/1000/bus")
        );
        assert_eq!(
            env.get("XAUTHORITY").map(String::as_str),
            Some("/run/user/1000/gdm/Xauthority")
        );
        assert_eq!(
            env.get("XDG_SESSION_DESKTOP").map(String::as_str),
            Some("KDE")
        );
        assert_eq!(env.get("GDK_SCALE").map(String::as_str), Some("2"));
        assert_eq!(env.get("GDK_DPI_SCALE").map(String::as_str), Some("1.25"));
        assert_eq!(env.get("QT_SCALE_FACTOR").map(String::as_str), Some("1.5"));
        assert_eq!(
            env.get("CROSSPASTE_USER_DATA_DIR").map(String::as_str),
            Some("/tmp/crosspaste-dev")
        );
        assert_eq!(
            env.get("PYTHONIOENCODING").map(String::as_str),
            Some("utf-8")
        );
        assert_eq!(
            env.get("CROSSPASTE_CLI").map(String::as_str),
            Some("/Applications/CrossPaste.app/Contents/bin/crosspaste")
        );
        assert_eq!(
            env.get("CROSSPASTE_LANGUAGE").map(String::as_str),
            Some("zh_hant")
        );
        for stripped in [
            "AWS_SECRET_ACCESS_KEY",
            "GITHUB_TOKEN",
            "OPENAI_API_KEY",
            "SSH_AUTH_SOCK",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "CROSSPASTE_DISABLE_AUTO_START_SYNC",
            "LC_evil",
            "JAVA_MAIN_CLASS_123",
            "JAVA_STARTED_ON_FIRST_THREAD_123",
            "CROSSPASTE_ACTION",
        ] {
            assert!(
                !env.contains_key(stripped),
                "expected sensitive/unsafe env var to be stripped: {stripped}"
            );
        }

        configure_plugin_environment(&mut env, None, "en", Some("zh-CN"), &[]);
        assert_eq!(
            env.get("CROSSPASTE_ACTION").map(String::as_str),
            Some("zh-CN")
        );

        configure_plugin_environment(&mut env, None, "en", None, &[]);
        assert!(!env.contains_key("CROSSPASTE_CLI"));
        assert!(!env.contains_key("CROSSPASTE_ACTION"));
    }

    #[test]
    fn extra_path_dirs_are_appended_once_after_inherited_path() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let mut env = HashMap::from([("PATH".to_owned(), format!("/usr/bin{sep}/usr/local/bin"))]);
        configure_plugin_environment(
            &mut env,
            None,
            "en",
            None,
            &["/opt/homebrew/bin".into(), "/usr/local/bin".into()],
        );
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some(format!("/usr/bin{sep}/usr/local/bin{sep}/opt/homebrew/bin").as_str())
        );
    }

    #[test]
    fn output_decoding_strips_bom_and_normalizes_crlf() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("你好\r\nworld\r\n".as_bytes());
        assert_eq!(decode_plugin_output(&bytes), "你好\nworld\n");
    }

    #[test]
    fn pipe_capture_keeps_output_up_to_limit_and_flags_rest() {
        let capture = PipeCapture::new(4);
        capture.push_chunk(b"hello world");
        assert_eq!(String::from_utf8(capture.bytes()).unwrap(), "hell");
        assert!(capture.is_truncated());
    }

    #[test]
    fn pipe_capture_within_limit_is_not_truncated() {
        let capture = PipeCapture::new(64);
        capture.push_chunk(b"hello");
        assert_eq!(String::from_utf8(capture.bytes()).unwrap(), "hello");
        assert!(!capture.is_truncated());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_passes_stdin_env_and_captures_stdout_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let executor = ProcessPluginExecutor::default();
        let result = executor
            .execute(
                dir.path(),
                &[
                    "/bin/sh".into(),
                    "-c".into(),
                    "cat; printf '|%s|%s' \"$CROSSPASTE_LANGUAGE\" \"$CROSSPASTE_ACTION\"; echo err >&2".into(),
                ],
                "hello",
                "zh",
                None,
                Some("ja"),
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.stdout, "hello|zh|ja");
        assert_eq!(result.stderr.trim(), "err");
        assert!(!result.stdout_truncated);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_runs_contained_relative_script_blocks_escapes_and_filters_child_env() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("demo");
        let outside_dir = temp.path().join("outside");
        std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let ok_script = plugin_dir.join("bin/ok.sh");
        std::fs::write(&ok_script, "#!/bin/sh\nprintf 'contained-ok'\n").unwrap();
        std::fs::set_permissions(&ok_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let marker = temp.path().join("escaped-marker");
        let outside_script = outside_dir.join("evil.sh");
        std::fs::write(
            &outside_script,
            format!("#!/bin/sh\n: > '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&outside_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::os::unix::fs::symlink(&outside_script, plugin_dir.join("escape.sh")).unwrap();

        let executor = ProcessPluginExecutor::default();

        // Contained relative executable runs cleanly.
        let ok = executor
            .execute(&plugin_dir, &["./bin/ok.sh".into()], "", "en", None, None)
            .await
            .unwrap();
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.stdout, "contained-ok");

        // Parent traversal and symlink escape fail before spawning.
        let traversal_err = executor
            .execute(
                &plugin_dir,
                &["../outside/evil.sh".into()],
                "",
                "en",
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(traversal_err.kind(), std::io::ErrorKind::InvalidInput);

        let symlink_err = executor
            .execute(&plugin_dir, &["./escape.sh".into()], "", "en", None, None)
            .await
            .unwrap_err();
        assert_eq!(symlink_err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!marker.exists(), "escaped binary must never execute");

        // Direct `env` invocation verifies the child sees only allowlisted + injected keys.
        let env_run = executor
            .execute(
                &plugin_dir,
                &["/usr/bin/env".into()],
                "",
                "zh",
                Some("/opt/crosspaste"),
                Some("en"),
            )
            .await
            .unwrap();
        assert_eq!(env_run.exit_code, Some(0));
        let child_keys: Vec<&str> = env_run
            .stdout
            .lines()
            .filter_map(|line| line.split_once('=').map(|(k, _)| k))
            .collect();
        assert!(child_keys.contains(&"PYTHONIOENCODING"));
        assert!(child_keys.contains(&"CROSSPASTE_LANGUAGE"));
        assert!(child_keys.contains(&"CROSSPASTE_ACTION"));
        assert!(child_keys.contains(&"CROSSPASTE_CLI"));
        for key in child_keys {
            let injected = matches!(
                key,
                "PYTHONIOENCODING" | "CROSSPASTE_LANGUAGE" | "CROSSPASTE_ACTION" | "CROSSPASTE_CLI"
            );
            assert!(
                injected || is_allowed_inherited_env_var(key),
                "unexpected host env var leaked to plugin child: {key}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_kills_process_tree_on_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let executor = ProcessPluginExecutor {
            timeout: Duration::from_millis(150),
            ..ProcessPluginExecutor::default()
        };
        let result = executor
            .execute(
                dir.path(),
                &["/bin/sh".into(), "-c".into(), "sleep 10".into()],
                "",
                "en",
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, None);
        assert!(!result.cancelled);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_aborts_pipe_drain_tasks_after_timeout_closing_read_end() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("wrote-after-close");
        let script = format!(
            "printf 'first\\n'; (sleep 0.35; if printf 'late\\n' 2>/dev/null; then : > '{}'; fi) &",
            marker.display()
        );
        let executor = ProcessPluginExecutor {
            timeout: Duration::from_secs(5),
            pipe_drain_timeout: Duration::from_millis(120),
            ..ProcessPluginExecutor::default()
        };
        let result = executor
            .execute(
                dir.path(),
                &["/bin/sh".into(), "-c".into(), script],
                "",
                "en",
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.stdout, "first\n");
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(
            !marker.exists(),
            "grandchild should see broken pipe after drain timeout aborts reader task"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_drains_stdout_and_aborts_open_stderr_on_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("wrote-stderr-after-close");
        // Grandchild closes stdout immediately (`>/dev/null`) so stdout reaches EOF while
        // stderr stays open past `pipe_drain_timeout`.
        let script = format!(
            "printf 'hello\\n'; (sleep 0.35; (printf 'late-err\\n' >&2) && : > '{}') >/dev/null &",
            marker.display()
        );
        let executor = ProcessPluginExecutor {
            timeout: Duration::from_secs(5),
            pipe_drain_timeout: Duration::from_millis(120),
            ..ProcessPluginExecutor::default()
        };
        let result = executor
            .execute(
                dir.path(),
                &["/bin/sh".into(), "-c".into(), script],
                "",
                "en",
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.stdout, "hello\n");
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(
            !marker.exists(),
            "stderr reader task must be aborted on timeout without repolling finished stdout task"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executor_cancels_and_kills_process_tree_on_shutdown_signal() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived-cancel");
        let script = format!("(sleep 0.4; : > '{}') & wait", marker.display());
        let executor = ProcessPluginExecutor {
            timeout: Duration::from_secs(10),
            ..ProcessPluginExecutor::default()
        };
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let cancel_trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = cancel_tx.send(true);
        });
        let result = executor
            .execute_cancellable(
                dir.path(),
                PluginSource::UserInstalled,
                &["/bin/sh".into(), "-c".into(), script],
                "",
                "en",
                None,
                None,
                Some(cancel_rx),
            )
            .await
            .unwrap();
        cancel_trigger.await.unwrap();
        assert_eq!(result.exit_code, None);
        assert!(result.cancelled);
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(
            !marker.exists(),
            "child process tree must be killed when cancel signal fires"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_executor_passes_stdin_env_and_captures_stdout_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let executor = ProcessPluginExecutor::default();
        let script = r#"$text = [Console]::In.ReadToEnd(); [Console]::Out.Write("$text|$env:CROSSPASTE_LANGUAGE|$env:CROSSPASTE_ACTION"); [Console]::Error.WriteLine("err")"#;
        let result = executor
            .execute(
                dir.path(),
                &[
                    "powershell".into(),
                    "-NoProfile".into(),
                    "-Command".into(),
                    script.into(),
                ],
                "hello",
                "zh",
                None,
                Some("ja"),
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.stdout, "hello|zh|ja");
        assert_eq!(result.stderr.trim(), "err");
        assert!(!result.stdout_truncated);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_executor_kills_process_tree_on_timeout() {
        use crosspaste_platform::process::{
            force_terminate_process as force_cleanup_pid, is_process_alive,
        };

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let escaped_pid_file = pid_file.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$child = Start-Process -FilePath 'cmd.exe' -ArgumentList '/c','ping -n 30 127.0.0.1 >nul' -WindowStyle Hidden -PassThru; \
             [IO.File]::WriteAllText('{escaped_pid_file}', [string]$child.Id); \
             Start-Sleep -Seconds 30"
        );
        let executor = ProcessPluginExecutor {
            timeout: Duration::from_secs(3),
            ..ProcessPluginExecutor::default()
        };

        let pid_file_for_watch = pid_file.clone();
        let watch_task = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if let Ok(text) = std::fs::read_to_string(&pid_file_for_watch)
                    && let Ok(pid) = text.trim().parse::<u32>()
                    && pid > 0
                {
                    return Some((pid, is_process_alive(pid)));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            None
        });

        let command = vec![
            "powershell".into(),
            "-NoProfile".into(),
            "-Command".into(),
            script,
        ];
        let (exec_result, watch_result) = tokio::join!(
            executor.execute(dir.path(), &command, "", "en", None, None),
            watch_task,
        );

        let result = exec_result.unwrap();
        assert_eq!(result.exit_code, None);
        assert!(!result.cancelled);

        let (grandchild_pid, alive_before_timeout) = watch_result
            .unwrap()
            .expect("grandchild process should start and write its PID before timeout");
        assert!(
            alive_before_timeout,
            "grandchild process {grandchild_pid} should be running before timeout"
        );

        let mut still_alive = is_process_alive(grandchild_pid);
        for _ in 0..10 {
            if !still_alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            still_alive = is_process_alive(grandchild_pid);
        }
        if still_alive {
            force_cleanup_pid(grandchild_pid);
        }
        assert!(
            !still_alive,
            "grandchild process {grandchild_pid} must exit when plugin process tree is killed on timeout"
        );
    }
}
