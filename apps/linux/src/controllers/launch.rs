//! Command-line launch flags and post-exit relaunch helpers for the Linux GTK4 shell.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crosspaste_ui_core::ShortcutAction;

/// Parses a CLI `--trigger <action>` name into a triggerable [`ShortcutAction`].
///
/// Accepts the canonical snake_case keys (matching `ShortcutAction::as_key()`) as well as
/// kebab-case aliases (e.g. `show-search`), case-insensitively. Excludes `ShortcutAction::Paste`.
pub fn parse_trigger_action(raw: &str) -> Option<ShortcutAction> {
    let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "show_search" => Some(ShortcutAction::ShowSearch),
        "show_main" => Some(ShortcutAction::ShowMain),
        "show_paste_panel" => Some(ShortcutAction::ShowPastePanel),
        "hide_window" => Some(ShortcutAction::HideWindow),
        "paste_plain_text" => Some(ShortcutAction::PastePlainText),
        "paste_primary_type" => Some(ShortcutAction::PastePrimaryType),
        "paste_local_last" => Some(ShortcutAction::PasteLocalLast),
        "paste_remote_last" => Some(ShortcutAction::PasteRemoteLast),
        "toggle_pasteboard_monitoring" => Some(ShortcutAction::TogglePasteboardMonitoring),
        "toggle_encrypt" => Some(ShortcutAction::ToggleEncrypt),
        _ => None,
    }
}

/// Formats a ready-to-paste desktop-shortcut command for invoking `action` via CLI IPC.
pub fn format_trigger_command(action: ShortcutAction) -> String {
    let exe_str = std::env::current_exe()
        .ok()
        .map(|exe| {
            let target = resolve_relaunch_executable(
                &exe,
                std::env::var_os("APPIMAGE").as_deref(),
                std::env::var_os("APPDIR").as_deref(),
                std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
            );
            target.executable
        })
        .and_then(|p| p.into_os_string().into_string().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "crosspaste-linux".to_owned());

    format_trigger_command_for_executable(&exe_str, action)
}

/// Pure helper formatting `<executable> --trigger <action_key>` with minimal POSIX quoting when
/// the executable path is empty or contains whitespace or shell metacharacters.
pub fn format_trigger_command_for_executable(executable: &str, action: ShortcutAction) -> String {
    let needs_quotes = executable.is_empty()
        || executable.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '\\'
                        | '$'
                        | '`'
                        | '('
                        | ')'
                        | '&'
                        | ';'
                        | '|'
                        | '<'
                        | '>'
                        | '#'
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '!'
                        | '~'
                        | '\n'
                        | '\r'
                )
        });
    let quoted_exe = if needs_quotes {
        let escaped = executable.replace('\'', "'\\''");
        format!("'{escaped}'")
    } else {
        executable.to_owned()
    };
    format!("{quoted_exe} --trigger {}", action.as_key())
}

/// Parsed CLI options for `crosspaste-linux`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchOptions {
    /// Start the service host without immediately presenting the history window.
    pub start_minimized: bool,
    /// Print the detected Linux session capabilities to stdout and exit without opening GTK.
    pub probe_session: bool,
    /// Print CLI usage information and exit.
    pub show_help: bool,
    /// Trigger a global shortcut action on the running instance (or on startup).
    pub trigger_action: Option<ShortcutAction>,
}

impl LaunchOptions {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut options = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            let s = arg.as_ref();
            let lower = s.to_ascii_lowercase();
            if let Some(val) = lower.strip_prefix("--trigger=") {
                options.trigger_action = parse_trigger_action(val);
                continue;
            }
            match lower.as_str() {
                "--minimize" => options.start_minimized = true,
                "--probe-session" => options.probe_session = true,
                "-h" | "--help" => options.show_help = true,
                "--trigger" => {
                    if let Some(next_arg) = iter.next() {
                        options.trigger_action = parse_trigger_action(next_arg.as_ref());
                    }
                }
                _ => {}
            }
        }
        options
    }

    pub fn usage() -> &'static str {
        "Usage: crosspaste-linux [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --minimize             Start the service host without opening the history window\n\
         \x20 --trigger <ACTION>     Trigger a global shortcut action on the running instance\n\
         \x20                        (show_search, show_main, show_paste_panel, hide_window,\n\
         \x20                        paste_plain_text, paste_primary_type, paste_local_last,\n\
         \x20                        paste_remote_last, toggle_pasteboard_monitoring, toggle_encrypt)\n\
         \x20 --probe-session        Print detected Linux session capabilities and exit\n\
         \x20 -h, --help             Show this help message"
    }
}

/// Resolves an optional packaged `start.sh` helper next to `executable` (matching Kotlin's
/// `/usr/lib/crosspaste/bin/start.sh` layout).
pub fn find_packaged_start_script(executable: &Path) -> Option<PathBuf> {
    let exe_dir = executable.parent()?;
    [
        exe_dir.join("start.sh"),
        exe_dir.join("bin").join("start.sh"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// Resolved post-exit relaunch target and optional AppImage extract-and-run flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchTarget {
    pub executable: PathBuf,
    pub is_appimage: bool,
    pub appimage_extract_and_run: bool,
}

fn is_appimage_extract_and_run(appdir: &Path, extract_env: Option<&std::ffi::OsStr>) -> bool {
    if let Some(raw) = extract_env.and_then(|v| v.to_str()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed != "0"
            && !trimmed.eq_ignore_ascii_case("false")
            && !trimmed.eq_ignore_ascii_case("no")
        {
            return true;
        }
    }
    appdir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("appimage_extracted_"))
}

/// Resolves the persistent executable path for post-exit relaunch, preferring the validated outer
/// `$APPIMAGE` file when running inside an AppImage (`$APPDIR` contains `current_exe`) so the
/// relaunch does not reference an ephemeral mount/extraction directory.
pub fn resolve_relaunch_executable(
    current_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    extract_env: Option<&std::ffi::OsStr>,
) -> RelaunchTarget {
    if let (Some(appimage_os), Some(appdir_os)) = (appimage, appdir)
        && !appimage_os.is_empty()
        && !appdir_os.is_empty()
    {
        let appimage_path = PathBuf::from(appimage_os);
        let appdir_path = PathBuf::from(appdir_os);
        if appimage_path.is_absolute()
            && appimage_path.is_file()
            && appdir_path.is_absolute()
            && appdir_path.is_dir()
        {
            let exe_cmp =
                std::fs::canonicalize(current_exe).unwrap_or_else(|_| current_exe.to_path_buf());
            let dir_cmp =
                std::fs::canonicalize(&appdir_path).unwrap_or_else(|_| appdir_path.clone());
            if exe_cmp.starts_with(&dir_cmp) {
                let extract_and_run = is_appimage_extract_and_run(&appdir_path, extract_env);
                return RelaunchTarget {
                    executable: appimage_path,
                    is_appimage: true,
                    appimage_extract_and_run: extract_and_run,
                };
            }
        }
    }
    RelaunchTarget {
        executable: current_exe.to_path_buf(),
        is_appimage: false,
        appimage_extract_and_run: false,
    }
}

/// Spawns a detached helper process that waits for `current_pid` to exit (releasing `app.lock`)
/// and then relaunches `executable` (matching Kotlin `linux_start.sh <pid>`).
///
/// Passes `current_pid` and `executable` strictly as positional arguments (`$1` / `$2`) — never
/// interpolated into a shell command string — and bounds the wait to 15 seconds so a stuck exit
/// never leaks a perpetual background shell.
pub fn spawn_relaunch_after_exit(current_pid: u32, executable: &Path) -> io::Result<()> {
    spawn_relaunch_after_exit_with_mode(current_pid, executable, false, false)
}

fn spawn_relaunch_after_exit_with_mode(
    current_pid: u32,
    executable: &Path,
    skip_packaged_start_script: bool,
    appimage_extract_and_run: bool,
) -> io::Result<()> {
    let start_script = if skip_packaged_start_script {
        None
    } else {
        find_packaged_start_script(executable)
    };
    let mut cmd = if let Some(start_script) = start_script {
        let mut c = Command::new("/bin/sh");
        c.arg(start_script).arg(current_pid.to_string());
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c")
            .arg(
                "pid=\"$1\"; exe=\"$2\"; shift 2; i=0; \
                 while kill -0 \"$pid\" 2>/dev/null && [ \"$i\" -lt 75 ]; do \
                   sleep 0.2; i=$((i + 1)); \
                 done; \
                 if ! kill -0 \"$pid\" 2>/dev/null; then exec \"$exe\" \"$@\"; fi",
            )
            .arg("--")
            .arg(current_pid.to_string())
            .arg(executable.as_os_str());
        if appimage_extract_and_run {
            c.arg("--appimage-extract-and-run");
        }
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().map(|_| ())
}

/// Convenience wrapper that schedules a relaunch of `std::env::current_exe()` (or validated outer
/// `$APPIMAGE`) after this process exits (used after storage migration completes and shuts down
/// `AppHost`).
pub fn relaunch_current_executable_after_exit() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let target = resolve_relaunch_executable(
        &exe,
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
        std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
    );
    spawn_relaunch_after_exit_with_mode(
        std::process::id(),
        &target.executable,
        target.is_appimage,
        target.appimage_extract_and_run,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_packaged_start_script_next_to_executable() {
        let dir =
            std::env::temp_dir().join(format!("crosspaste-launch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("crosspaste-linux");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(find_packaged_start_script(&exe), None);

        let start_sh = bin_dir.join("start.sh");
        std::fs::write(&start_sh, b"#!/bin/sh\n").unwrap();
        assert_eq!(find_packaged_start_script(&exe), Some(start_sh));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_known_flags_case_insensitively() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--MINIMIZE", "--probe-session"]);
        assert!(opts.start_minimized);
        assert!(opts.probe_session);
        assert!(!opts.show_help);
    }

    #[test]
    fn defaults_to_false_and_ignores_unknown_flags() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--unknown"]);
        assert_eq!(opts, LaunchOptions::default());
    }

    #[test]
    fn parses_help_short_and_long() {
        assert!(LaunchOptions::parse(["crosspaste-linux", "-h"]).show_help);
        assert!(LaunchOptions::parse(["crosspaste-linux", "--help"]).show_help);
    }

    #[test]
    fn parses_trigger_action_variants_and_formats_command() {
        assert_eq!(
            LaunchOptions::parse(["crosspaste-linux", "--trigger", "show_search"]).trigger_action,
            Some(ShortcutAction::ShowSearch)
        );
        assert_eq!(
            LaunchOptions::parse(["crosspaste-linux", "--trigger=show-main"]).trigger_action,
            Some(ShortcutAction::ShowMain)
        );
        assert_eq!(
            LaunchOptions::parse(["crosspaste-linux", "--TRIGGER=Paste_Plain_Text"]).trigger_action,
            Some(ShortcutAction::PastePlainText)
        );
        assert_eq!(
            LaunchOptions::parse(["crosspaste-linux", "--trigger", "paste"]).trigger_action,
            None
        );
        assert_eq!(
            LaunchOptions::parse(["crosspaste-linux", "--trigger", "unknown"]).trigger_action,
            None
        );
        assert_eq!(
            format_trigger_command_for_executable(
                "/usr/bin/crosspaste-linux",
                ShortcutAction::ShowSearch
            ),
            "/usr/bin/crosspaste-linux --trigger show_search"
        );
        assert_eq!(
            format_trigger_command_for_executable(
                "/home/user/My Apps/crosspaste-linux",
                ShortcutAction::PastePlainText
            ),
            "'/home/user/My Apps/crosspaste-linux' --trigger paste_plain_text"
        );
        assert_eq!(
            format_trigger_command_for_executable(
                "/opt/app(v3)&beta;1/crosspaste-linux",
                ShortcutAction::ShowSearch
            ),
            "'/opt/app(v3)&beta;1/crosspaste-linux' --trigger show_search"
        );
        assert_eq!(
            format_trigger_command_for_executable(
                "/opt/a|b<c>d#e*f?g~h/crosspaste-linux",
                ShortcutAction::ShowMain
            ),
            "'/opt/a|b<c>d#e*f?g~h/crosspaste-linux' --trigger show_main"
        );
        assert_eq!(
            format_trigger_command_for_executable(
                "/opt/CrossPaste[3]/crosspaste-linux",
                ShortcutAction::ShowSearch
            ),
            "'/opt/CrossPaste[3]/crosspaste-linux' --trigger show_search"
        );
        assert_eq!(
            format_trigger_command_for_executable("/bin/[s]h", ShortcutAction::ShowSearch),
            "'/bin/[s]h' --trigger show_search"
        );
    }

    #[test]
    fn resolve_relaunch_executable_prefers_validated_appimage() {
        let dir = std::env::temp_dir().join(format!(
            "crosspaste-launch-appimage-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let appdir = dir.join("appimage_extracted_abc");
        let inner = appdir.join("usr/bin/crosspaste-linux");
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        std::fs::write(&inner, b"").unwrap();
        let outer = dir.join("CrossPaste.AppImage");
        std::fs::write(&outer, b"").unwrap();

        assert_eq!(
            resolve_relaunch_executable(
                &inner,
                Some(outer.as_os_str()),
                Some(appdir.as_os_str()),
                None
            ),
            RelaunchTarget {
                executable: outer.clone(),
                is_appimage: true,
                appimage_extract_and_run: true,
            }
        );
        assert_eq!(
            resolve_relaunch_executable(&inner, None, Some(appdir.as_os_str()), None),
            RelaunchTarget {
                executable: inner.clone(),
                is_appimage: false,
                appimage_extract_and_run: false,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
