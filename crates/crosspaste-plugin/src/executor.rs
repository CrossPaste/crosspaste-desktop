//! Port of Kotlin `com.crosspaste.plugin.ProcessPluginExecutor`.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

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

        let resolved = resolve_plugin_command(directory, command);
        let Some((program, args)) = resolved.split_first() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "plugin command is empty",
            ));
        };

        let mut env: HashMap<String, String> = std::env::vars().collect();
        configure_plugin_environment(
            &mut env,
            cli_binary_path,
            language,
            action,
            &self.extra_path_dirs,
        );

        let mut cmd = Command::new(program);
        cmd.args(args)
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

/// A relative executable containing a path separator (`./tool`, `bin\tool.exe`) resolves against the
/// plugin directory; bare names (`powershell`) keep the PATH lookup, and arguments resolve through
/// the working directory.
pub fn resolve_plugin_command(directory: &Path, command: &[String]) -> Vec<String> {
    let Some((executable, rest)) = command.split_first() else {
        return Vec::new();
    };
    let is_relative_path = !Path::new(executable).is_absolute()
        && (executable.contains('/') || executable.contains('\\'));
    let resolved = if is_relative_path {
        directory.join(executable).to_string_lossy().into_owned()
    } else {
        executable.clone()
    };
    let mut out = Vec::with_capacity(command.len());
    out.push(resolved);
    out.extend_from_slice(rest);
    out
}

/// Drops JVM launcher variables (for parity with Kotlin), appends `extra_path_dirs` once after
/// inherited `PATH`, sets `PYTHONIOENCODING=utf-8` and `CROSSPASTE_LANGUAGE`, and sets or removes
/// `CROSSPASTE_ACTION` and `CROSSPASTE_CLI`.
pub fn configure_plugin_environment(
    env: &mut HashMap<String, String>,
    cli_binary_path: Option<&str>,
    language: &str,
    action: Option<&str>,
    extra_path_dirs: &[String],
) {
    env.retain(|k, _| {
        !k.starts_with("JAVA_MAIN_CLASS_") && !k.starts_with("JAVA_STARTED_ON_FIRST_THREAD_")
    });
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
    fn relative_executables_with_separator_resolve_against_plugin_directory() {
        let plugin_dir = PathBuf::from("/tmp/plugins/demo");
        assert_eq!(
            resolve_plugin_command(&plugin_dir, &["bin/tool".into(), "run.sh".into()]),
            vec![
                plugin_dir.join("bin/tool").to_string_lossy().into_owned(),
                "run.sh".to_owned()
            ]
        );
        assert_eq!(
            resolve_plugin_command(&plugin_dir, &["./tool".into()]),
            vec![plugin_dir.join("./tool").to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn bare_and_absolute_executables_are_left_for_os_to_resolve() {
        let plugin_dir = PathBuf::from("/tmp/plugins/demo");
        assert_eq!(
            resolve_plugin_command(
                &plugin_dir,
                &["powershell".into(), "-File".into(), "run.ps1".into()]
            ),
            vec!["powershell", "-File", "run.ps1"]
        );
        assert_eq!(
            resolve_plugin_command(&plugin_dir, &["/bin/sh".into(), "run.sh".into()]),
            vec!["/bin/sh", "run.sh"]
        );
    }

    #[test]
    fn empty_command_returns_empty_vec() {
        assert!(resolve_plugin_command(Path::new("/tmp"), &[]).is_empty());
    }

    #[test]
    fn environment_drops_launcher_variables_and_injects_plugin_variables() {
        let mut env = HashMap::from([
            ("PATH".to_owned(), "/usr/bin".to_owned()),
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
        assert!(!env.keys().any(|k| k.starts_with("JAVA_")));
        assert!(!env.contains_key("CROSSPASTE_ACTION"));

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
