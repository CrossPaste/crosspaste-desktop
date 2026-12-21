//! Terminal formatting, CJK/Emoji cell-width truncation, device ID prefix resolution, hidden PIN
//! input, and `$EDITOR` round-trip helpers (1:1 port of Kotlin CLI helpers).

use std::env;
#[cfg(unix)]
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::Path;
use std::process::Command;

use crosspaste_core::time::now_epoch_millis;
use unicode_width::UnicodeWidthChar;

use crosspaste_app::cli::api::CliPasteSummaryDto;

/// Strips C0/C1 control characters and DEL so pasteboard-derived text can never inject terminal
/// escape sequences.
pub fn sanitize_terminal_text(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let code = c as u32;
            !c.is_control() && !(0x80..=0x9F).contains(&code)
        })
        .collect()
}

/// Joins embedded newlines and whitespace runs into single spaces and sanitizes control chars.
pub fn collapse_preview_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            in_space = false;
            let code = ch as u32;
            if !ch.is_control() && !(0x80..=0x9F).contains(&code) {
                out.push(ch);
            }
        }
    }
    out
}

/// Approximate terminal cell width of a single Unicode scalar value (matches Kotlin
/// `approxCellWidth`: VS16 counts 1 so emoji-widened glyphs never overflow a row).
pub fn char_cell_width(ch: char) -> usize {
    match ch as u32 {
        0xFE0F => 1,
        _ => ch.width().unwrap_or(0),
    }
}

/// Total display cell width of `text`.
pub fn display_cells(text: &str) -> usize {
    text.chars().map(char_cell_width).sum()
}

fn is_cluster_continuation(ch: char) -> bool {
    ch == '\u{FE0F}' || char_cell_width(ch) == 0
}

/// Truncates `text` to fit within `max_cells` terminal columns using Unicode display width,
/// keeping combining marks, joiners, and variation selectors attached to their base character.
pub fn truncate_to_cell_width(text: &str, max_cells: usize) -> String {
    if max_cells == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut cells = 0usize;
    let mut i = 0usize;
    let mut out = String::new();
    while i < chars.len() {
        let mut j = i + 1;
        let mut cluster_cells = char_cell_width(chars[i]);
        while j < chars.len() && is_cluster_continuation(chars[j]) {
            cluster_cells += char_cell_width(chars[j]);
            j += 1;
        }
        if cells + cluster_cells > max_cells {
            break;
        }
        cells += cluster_cells;
        for &c in &chars[i..j] {
            out.push(c);
        }
        i = j;
    }
    out
}

pub fn format_relative_time(epoch_millis: i64) -> String {
    format_relative_time_at(epoch_millis, now_epoch_millis())
}

fn format_relative_time_at(epoch_millis: i64, now_millis: i64) -> String {
    let diff = now_millis.saturating_sub(epoch_millis).max(0);
    let seconds = diff / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;

    if seconds < 60 {
        format!("{seconds}s ago")
    } else if minutes < 60 {
        format!("{minutes}m ago")
    } else if hours < 24 {
        format!("{hours}h ago")
    } else if days < 30 {
        format!("{days}d ago")
    } else {
        format!("{}mo ago", days / 30)
    }
}

pub fn format_size(bytes: i64) -> String {
    let bytes = bytes.max(0);
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{}KB", bytes / 1024)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{}MB", bytes / (1024 * 1024))
    } else {
        format!("{}GB", bytes / (1024 * 1024 * 1024))
    }
}

pub fn row_width_budget() -> usize {
    if io::stdout().is_terminal() {
        let cols = crate::terminal::terminal_size().width;
        if cols > 0 {
            return cols;
        }
    }
    if let Ok(raw) = env::var("COLUMNS")
        && let Ok(cols) = raw.trim().parse::<usize>()
        && cols > 0
    {
        return cols;
    }
    80
}

pub fn print_paste_rows(items: &[CliPasteSummaryDto], show_remote: bool, show_size: bool) {
    let width = row_width_budget();
    let use_color = io::stdout().is_terminal() && env::var_os("NO_COLOR").is_none();
    for item in items {
        let fav = if item.tagged { "*" } else { " " };
        let id = format!("{:>8}", item.id);
        let type_col = format!("{:<6}", item.type_name);
        let remote = if item.remote { "R" } else { "L" };
        let time = format!("{:<8}", format_relative_time(item.create_time));
        let size = format!("{:<6}", format_size(item.size));

        let prefix_cells = fav.len()
            + 1
            + id.len()
            + 1
            + type_col.len()
            + 1
            + if show_remote { remote.len() + 1 } else { 0 }
            + time.len()
            + 1
            + if show_size { size.len() + 1 } else { 0 };
        let preview_budget = width.saturating_sub(prefix_cells);
        let preview =
            truncate_to_cell_width(&collapse_preview_whitespace(&item.preview), preview_budget);

        let mut line = String::new();
        if item.tagged && use_color {
            line.push_str(&format!("\x1b[33m{fav}\x1b[0m "));
        } else {
            line.push_str(fav);
            line.push(' ');
        }
        line.push_str(&id);
        line.push(' ');
        if use_color {
            line.push_str(&format!("\x1b[36m{type_col}\x1b[0m "));
        } else {
            line.push_str(&type_col);
            line.push(' ');
        }
        if show_remote {
            line.push_str(remote);
            line.push(' ');
        }
        if use_color {
            line.push_str(&format!("\x1b[90m{time}\x1b[0m "));
        } else {
            line.push_str(&time);
            line.push(' ');
        }
        if show_size {
            if use_color {
                line.push_str(&format!("\x1b[90m{size}\x1b[0m "));
            } else {
                line.push_str(&size);
                line.push(' ');
            }
        }
        line.push_str(&preview);
        println!("{line}");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceIdResolution {
    Resolved(String),
    NotFound,
    Ambiguous(Vec<String>),
}

/// Exact case-insensitive match wins; otherwise a unique case-insensitive prefix resolves.
pub fn resolve_device_id(input: &str, ids: &[String]) -> DeviceIdResolution {
    if input.trim().is_empty() {
        return DeviceIdResolution::NotFound;
    }
    if let Some(exact) = ids.iter().find(|id| id.eq_ignore_ascii_case(input)) {
        return DeviceIdResolution::Resolved(exact.clone());
    }
    let lower = input.to_ascii_lowercase();
    let matches: Vec<String> = ids
        .iter()
        .filter(|id| id.to_ascii_lowercase().starts_with(&lower))
        .cloned()
        .collect();
    match matches.len() {
        0 => DeviceIdResolution::NotFound,
        1 => DeviceIdResolution::Resolved(matches.into_iter().next().unwrap()),
        _ => DeviceIdResolution::Ambiguous(matches),
    }
}

/// Reads a single line from stdin with terminal echo disabled (for pairing PIN entry).
/// Returns `None` if hidden input cannot be guaranteed on an interactive terminal.
pub fn read_line_no_echo() -> Option<String> {
    #[cfg(unix)]
    {
        struct EchoGuard {
            fd: i32,
            orig: libc::termios,
        }
        impl Drop for EchoGuard {
            fn drop(&mut self) {
                unsafe {
                    libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
                }
            }
        }

        let _guard = if io::stdin().is_terminal() {
            let mut termios = std::mem::MaybeUninit::<libc::termios>::zeroed();
            let fd = libc::STDIN_FILENO;
            if unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) } != 0 {
                eprintln!("Error: unable to disable terminal echo for hidden PIN input.");
                return None;
            }
            let orig = unsafe { termios.assume_init() };
            let mut hidden = orig;
            hidden.c_lflag &= !libc::ECHO;
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
                eprintln!("Error: unable to disable terminal echo for hidden PIN input.");
                return None;
            }
            Some(EchoGuard { fd, orig })
        } else {
            None
        };

        let mut line = String::new();
        let stdin = io::stdin();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_owned()),
        }
    }
    #[cfg(windows)]
    {
        use std::process::Stdio;
        use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

        use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            SetConsoleCtrlHandler, SetConsoleMode,
        };

        // Lock-free state used by the Windows console control handler so Ctrl+C / Ctrl+Break
        // restores the shared parent console mode before `ExitProcess` skips Rust `Drop`.
        static ACTIVE_CONSOLE_RESTORE: AtomicBool = AtomicBool::new(false);
        static ACTIVE_CONSOLE_HANDLE: AtomicIsize = AtomicIsize::new(0);
        static ACTIVE_CONSOLE_ORIG_MODE: AtomicU32 = AtomicU32::new(0);
        static ACTIVE_STTY_RESTORE: AtomicBool = AtomicBool::new(false);

        unsafe extern "system" fn restore_console_echo_on_ctrl(_ctrl_type: u32) -> i32 {
            if ACTIVE_CONSOLE_RESTORE.swap(false, Ordering::AcqRel) {
                let handle = ACTIVE_CONSOLE_HANDLE.load(Ordering::Acquire) as HANDLE;
                let orig_mode = ACTIVE_CONSOLE_ORIG_MODE.load(Ordering::Acquire);
                unsafe {
                    let _ = SetConsoleMode(handle, orig_mode);
                }
            }
            // Return FALSE (0) so the default termination handler proceeds after restoring echo.
            0
        }

        unsafe extern "system" fn restore_stty_echo_on_ctrl(_ctrl_type: u32) -> i32 {
            if ACTIVE_STTY_RESTORE.swap(false, Ordering::AcqRel) {
                let _ = Command::new("stty")
                    .arg("echo")
                    .stdin(Stdio::inherit())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            0
        }

        enum WindowsEchoGuard {
            NativeConsole { handle: HANDLE, orig_mode: u32 },
            SttyPty,
        }

        impl Drop for WindowsEchoGuard {
            fn drop(&mut self) {
                match self {
                    Self::NativeConsole { handle, orig_mode } => {
                        unsafe {
                            let _ = SetConsoleCtrlHandler(Some(restore_console_echo_on_ctrl), 0);
                        }
                        if ACTIVE_CONSOLE_RESTORE.swap(false, Ordering::AcqRel) {
                            unsafe {
                                let _ = SetConsoleMode(*handle, *orig_mode);
                            }
                        }
                    }
                    Self::SttyPty => {
                        unsafe {
                            let _ = SetConsoleCtrlHandler(Some(restore_stty_echo_on_ctrl), 0);
                        }
                        if ACTIVE_STTY_RESTORE.swap(false, Ordering::AcqRel) {
                            let _ = Command::new("stty")
                                .arg("echo")
                                .stdin(Stdio::inherit())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .status();
                        }
                    }
                }
            }
        }

        let _guard = if io::stdin().is_terminal() {
            let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let mut orig_mode: u32 = 0;
            let is_native_console = !handle.is_null()
                && handle != INVALID_HANDLE_VALUE
                && unsafe { GetConsoleMode(handle, &mut orig_mode) } != 0;

            if is_native_console {
                ACTIVE_CONSOLE_HANDLE.store(handle as isize, Ordering::Release);
                ACTIVE_CONSOLE_ORIG_MODE.store(orig_mode, Ordering::Release);
                ACTIVE_CONSOLE_RESTORE.store(true, Ordering::Release);
                if unsafe { SetConsoleCtrlHandler(Some(restore_console_echo_on_ctrl), 1) } == 0 {
                    ACTIVE_CONSOLE_RESTORE.store(false, Ordering::Release);
                    eprintln!("Error: unable to protect console echo restore handler.");
                    return None;
                }
                if unsafe { SetConsoleMode(handle, orig_mode & !ENABLE_ECHO_INPUT) } == 0 {
                    ACTIVE_CONSOLE_RESTORE.store(false, Ordering::Release);
                    unsafe {
                        let _ = SetConsoleCtrlHandler(Some(restore_console_echo_on_ctrl), 0);
                    }
                    eprintln!("Error: unable to disable console echo for hidden PIN input.");
                    return None;
                }
                Some(WindowsEchoGuard::NativeConsole { handle, orig_mode })
            } else {
                // MSYS2 / Git Bash / Cygwin named-pipe PTYs report `is_terminal() == true` even
                // though `GetConsoleMode` fails; hide input via `stty -echo` and fail closed if
                // `stty` is unavailable or returns an error.
                ACTIVE_STTY_RESTORE.store(true, Ordering::Release);
                let ctrl_registered =
                    unsafe { SetConsoleCtrlHandler(Some(restore_stty_echo_on_ctrl), 1) } != 0;
                let stty_ok = Command::new("stty")
                    .arg("-echo")
                    .stdin(Stdio::inherit())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !stty_ok {
                    ACTIVE_STTY_RESTORE.store(false, Ordering::Release);
                    if ctrl_registered {
                        unsafe {
                            let _ = SetConsoleCtrlHandler(Some(restore_stty_echo_on_ctrl), 0);
                        }
                    }
                    eprintln!("Error: unable to disable terminal echo for hidden PIN input.");
                    return None;
                }
                Some(WindowsEchoGuard::SttyPty)
            }
        } else {
            None
        };

        let mut line = String::new();
        let stdin = io::stdin();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_owned()),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        eprintln!("Error: hidden PIN input is not supported on this platform.");
        None
    }
}

pub const FALLBACK_EDITOR: &str = if cfg!(windows) { "notepad" } else { "vi" };

pub const EDITABLE_PASTE_TYPES: &[&str] = &["text", "link", "html", "rtf", "color"];

pub fn resolve_editor() -> String {
    env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env::var("EDITOR").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| FALLBACK_EDITOR.to_owned())
}

pub fn edit_temp_file_name(id: i64, type_name: &str) -> String {
    let ext = match type_name {
        "html" => "html",
        "rtf" => "rtf",
        _ => "txt",
    };
    format!("crosspaste-edit-{id}.{ext}")
}

/// Strips an editor-added trailing newline (LF or CRLF) when the original content had none.
pub fn normalize_edited_content(original: &str, edited: &str) -> String {
    if original.ends_with('\n') {
        return edited.to_owned();
    }
    if let Some(stripped) = edited.strip_suffix("\r\n") {
        stripped.to_owned()
    } else if let Some(stripped) = edited.strip_suffix('\n') {
        stripped.to_owned()
    } else {
        edited.to_owned()
    }
}

pub fn create_private_edit_temp_dir() -> io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix("crosspaste-edit-")
        .tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

pub fn run_editor(editor: &str, file_path: &Path) -> io::Result<i32> {
    let path_str = file_path.to_string_lossy();
    #[cfg(unix)]
    {
        let quoted = format!("'{}'", path_str.replace('\'', "'\\''"));
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{editor} {quoted}"))
            .status()?;
        Ok(status.code().unwrap_or(1))
    }
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .arg("/C")
            .arg(format!("{editor} \"{path_str}\""))
            .status()?;
        Ok(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_terminal_control_sequences() {
        assert_eq!(
            sanitize_terminal_text("hello\x1b[31mworld\x07\u{0085}!"),
            "hello[31mworld!"
        );
        assert_eq!(
            collapse_preview_whitespace("  hello\n\t  world \x1b[2J "),
            "hello world [2J"
        );
    }

    #[test]
    fn truncates_cjk_by_display_cells() {
        assert_eq!(truncate_to_cell_width("你好世界", 4), "你好");
        assert_eq!(truncate_to_cell_width("你好世界", 5), "你好");
        assert_eq!(truncate_to_cell_width("a你b", 3), "a你");
    }

    #[test]
    fn resolves_device_id_exact_and_unique_prefix() {
        let ids = vec!["abc12345".into(), "abd99999".into(), "xyz00000".into()];
        assert_eq!(
            resolve_device_id("ABC12345", &ids),
            DeviceIdResolution::Resolved("abc12345".into())
        );
        assert_eq!(
            resolve_device_id("abc", &ids),
            DeviceIdResolution::Resolved("abc12345".into())
        );
        assert_eq!(
            resolve_device_id("ab", &ids),
            DeviceIdResolution::Ambiguous(vec!["abc12345".into(), "abd99999".into()])
        );
        assert_eq!(resolve_device_id("zzz", &ids), DeviceIdResolution::NotFound);
    }

    #[test]
    fn normalizes_editor_trailing_newline() {
        assert_eq!(normalize_edited_content("hello", "hello\n"), "hello");
        assert_eq!(normalize_edited_content("hello", "hello\r\n"), "hello");
        assert_eq!(normalize_edited_content("hello\n", "hello\n"), "hello\n");
    }

    #[test]
    fn format_relative_time_clamps_future_timestamps() {
        assert_eq!(format_relative_time_at(20_000, 10_000), "0s ago");
        assert_eq!(format_relative_time_at(i64::MAX, 10_000), "0s ago");
        assert_eq!(format_relative_time_at(5_000, 10_000), "5s ago");
    }
}
