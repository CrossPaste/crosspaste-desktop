//! Cross-platform terminal primitives for interactive CLI commands (`pick`, Sixel DA1 probing,
//! terminal sizing, ANSI color level detection, raw-mode key reading, and signal/console guards).
//!
//! Works uniformly on macOS, Linux (POSIX `termios` + `ioctl` + `poll`), and Windows (Win32
//! Console API with Virtual Terminal input/output modes), with zero extra crate dependencies.

use std::env;
use std::io;
use std::time::{Duration, Instant};

/// Detected terminal dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub width: usize,
    pub height: usize,
}

/// Color capability tier, matching Kotlin/Mordant's downgrade-aware palette levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnsiLevel {
    None,
    Ansi16,
    Ansi256,
    Truecolor,
}

/// Key code decoded from raw terminal input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    PageUp,
    PageDown,
    Home,
    End,
    Other,
}

/// Decoded terminal keyboard event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
}

impl KeyEvent {
    pub const fn simple(key: KeyCode) -> Self {
        Self {
            key,
            ctrl: false,
            alt: false,
        }
    }

    pub const fn ctrl(ch: char) -> Self {
        Self {
            key: KeyCode::Char(ch),
            ctrl: true,
            alt: false,
        }
    }

    pub const fn alt(ch: char) -> Self {
        Self {
            key: KeyCode::Char(ch),
            ctrl: false,
            alt: true,
        }
    }
}

/// Cursor show + alternate-screen exit sequence written on abnormal termination.
const RESTORE_SEQUENCE: &[u8] = b"\x1b[?25h\x1b[?1049l";

/// Short disambiguation window after a bare `ESC` byte so real Escape presses stay responsive
/// while multi-byte CSI/SS3 sequences (arrows, PgUp/PgDn, Home/End) are never split.
const ESCAPE_SEQUENCE_TIMEOUT: Duration = Duration::from_millis(25);

/// Queries live terminal dimensions (`COLUMNS`/`LINES` fallback when stdout is not a TTY or
/// the OS query fails, defaulting to 80x24).
pub fn terminal_size() -> TerminalSize {
    if let Some(size) = platform::os_terminal_size() {
        return size;
    }
    let width = env::var("COLUMNS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(80);
    let height = env::var("LINES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(24);
    TerminalSize { width, height }
}

/// Detects the terminal's ANSI color capability from stdout interactivity and environment variables.
pub fn detect_ansi_level(stdout_interactive: bool) -> AnsiLevel {
    detect_ansi_level_with(stdout_interactive, |key| env::var(key).ok())
}

pub fn detect_ansi_level_with<F>(stdout_interactive: bool, env_get: F) -> AnsiLevel
where
    F: Fn(&str) -> Option<String>,
{
    if !stdout_interactive {
        return AnsiLevel::None;
    }
    if env_get("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return AnsiLevel::None;
    }
    let term = env_get("TERM").unwrap_or_default();
    if term.eq_ignore_ascii_case("dumb") {
        return AnsiLevel::None;
    }
    let colorterm = env_get("COLORTERM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return AnsiLevel::Truecolor;
    }
    if env_get("WT_SESSION").is_some_and(|v| !v.is_empty()) {
        return AnsiLevel::Truecolor;
    }
    let term_program = env_get("TERM_PROGRAM").unwrap_or_default();
    if term_program == "iTerm.app"
        || term_program == "WezTerm"
        || term_program.eq_ignore_ascii_case("ghostty")
        || term_program == "vscode"
        || term_program == "Hyper"
    {
        return AnsiLevel::Truecolor;
    }
    if term_program == "Apple_Terminal" {
        return AnsiLevel::Ansi256;
    }
    let term_lower = term.to_ascii_lowercase();
    if term_lower.contains("kitty")
        || term_lower.contains("ghostty")
        || term_lower.contains("truecolor")
        || term_lower.contains("direct")
    {
        return AnsiLevel::Truecolor;
    }
    if term_lower.contains("256color") {
        return AnsiLevel::Ansi256;
    }
    AnsiLevel::Ansi16
}

/// Installs an external-termination guard (`SIGINT`/`SIGTERM`/`SIGHUP` on POSIX,
/// `SetConsoleCtrlHandler` on Windows) so a full-screen TUI never strands the shell in raw mode
/// on the alternate screen.
pub fn install_terminal_guard() {
    platform::install_terminal_guard();
}

/// Restores console modes saved by [`install_terminal_guard`]. No-op on POSIX; ensures a clean
/// console on Windows after exiting raw mode (e.g., before spawning `$EDITOR` via Ctrl-E).
pub fn restore_console_modes() {
    platform::restore_console_modes();
}

/// Runs one raw-mode query transaction against the controlling terminal (used for Sixel DA1 +
/// XTWINOPS cell-size probing). Must only be called when stdin and stdout are both interactive
/// and NO other raw-mode session is open.
pub fn query_terminal_raw<F>(payload: &str, timeout: Duration, is_complete: F) -> Option<String>
where
    F: Fn(&str) -> bool,
{
    platform::query_terminal_raw(payload, timeout, is_complete)
}

/// RAII raw-mode terminal session for interactive key reading.
pub struct RawTerminalSession {
    inner: platform::RawModeHandle,
    buf: Vec<u8>,
    #[cfg(windows)]
    pending_high_surrogate: Option<u16>,
}

impl RawTerminalSession {
    pub fn enter() -> io::Result<Self> {
        let inner = platform::RawModeHandle::enter()?;
        Ok(Self {
            inner,
            buf: Vec::with_capacity(64),
            #[cfg(windows)]
            pending_high_surrogate: None,
        })
    }

    /// Waits up to `timeout` for the next key event. Returns `Ok(None)` when the timeout expires
    /// with no key pressed.
    pub fn read_key(&mut self, timeout: Duration) -> io::Result<Option<KeyEvent>> {
        if let Some(ev) = parse_next_key(&mut self.buf, false) {
            return Ok(Some(ev));
        }

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(parse_next_key(&mut self.buf, true));
            }
            let mut wait = deadline.saturating_duration_since(now);
            if !self.buf.is_empty() {
                wait = wait.min(ESCAPE_SEQUENCE_TIMEOUT);
            }

            let got_input = {
                #[cfg(windows)]
                {
                    self.inner
                        .read_into(&mut self.buf, &mut self.pending_high_surrogate, wait)?
                }
                #[cfg(not(windows))]
                {
                    self.inner.read_into(&mut self.buf, wait)?
                }
            };

            if let Some(ev) = parse_next_key(&mut self.buf, false) {
                return Ok(Some(ev));
            }

            if !got_input && !self.buf.is_empty() {
                // Disambiguation window elapsed after bare ESC or incomplete sequence.
                return Ok(parse_next_key(&mut self.buf, true));
            }
        }
    }
}

/// Parses and consumes the next [`KeyEvent`] from `buf`.
///
/// When `flush_incomplete` is `false`, a lone leading `ESC` (`0x1B`), an incomplete CSI/SS3
/// escape sequence, or an incomplete UTF-8 multibyte sequence returns `None` so the caller can
/// wait briefly for the remaining bytes. When `flush_incomplete` is `true`, a lone `ESC` resolves
/// to [`KeyCode::Escape`] and truncated sequences are drained cleanly.
pub fn parse_next_key(buf: &mut Vec<u8>, flush_incomplete: bool) -> Option<KeyEvent> {
    if buf.is_empty() {
        return None;
    }

    let first = buf[0];
    match first {
        0x1B => parse_escape_sequence(buf, flush_incomplete),
        b'\r' | b'\n' => {
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Enter))
        }
        b'\t' => {
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Tab))
        }
        0x7F | 0x08 => {
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Backspace))
        }
        0x01..=0x1A => {
            buf.remove(0);
            let ch = (first - 1 + b'a') as char;
            Some(KeyEvent::ctrl(ch))
        }
        0x00 | 0x1C..=0x1F => {
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Other))
        }
        0x20..=0x7E => {
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Char(first as char)))
        }
        _ => parse_utf8_char(buf, flush_incomplete),
    }
}

fn parse_escape_sequence(buf: &mut Vec<u8>, flush_incomplete: bool) -> Option<KeyEvent> {
    if buf.len() == 1 {
        if flush_incomplete {
            buf.remove(0);
            return Some(KeyEvent::simple(KeyCode::Escape));
        }
        return None;
    }

    match buf[1] {
        b'[' => parse_csi(buf, flush_incomplete),
        b'O' => parse_ss3(buf, flush_incomplete),
        0x1B => {
            // Double ESC: emit first ESC immediately.
            buf.remove(0);
            Some(KeyEvent::simple(KeyCode::Escape))
        }
        second => {
            // Alt + key
            if second.is_ascii() {
                buf.drain(..2);
                let ev = match second {
                    0x20..=0x7E => KeyEvent::alt(second as char),
                    _ => KeyEvent {
                        key: KeyCode::Other,
                        ctrl: false,
                        alt: true,
                    },
                };
                Some(ev)
            } else {
                let needed = utf8_char_width(second);
                if buf.len() < 1 + needed {
                    if !flush_incomplete {
                        return None;
                    }
                    buf.drain(..);
                    return Some(KeyEvent::simple(KeyCode::Other));
                }
                let slice: Vec<u8> = buf.drain(..1 + needed).collect();
                let ch = std::str::from_utf8(&slice[1..])
                    .ok()
                    .and_then(|s| s.chars().next());
                Some(match ch {
                    Some(c) => KeyEvent::alt(c),
                    None => KeyEvent::simple(KeyCode::Other),
                })
            }
        }
    }
}

fn parse_csi(buf: &mut Vec<u8>, flush_incomplete: bool) -> Option<KeyEvent> {
    // CSI format: ESC [ <params 0x30..=0x3F>* <intermediates 0x20..=0x2F>* <final 0x40..=0x7E>
    let mut i = 2usize;
    while i < buf.len() {
        let b = buf[i];
        if (0x40..=0x7E).contains(&b) {
            let params = std::str::from_utf8(&buf[2..i]).unwrap_or("").to_owned();
            let final_byte = b;
            buf.drain(..=i);
            return Some(decode_csi(&params, final_byte));
        }
        if !(0x20..=0x3F).contains(&b) {
            // Malformed CSI: drop ESC [ so we don't stall.
            buf.drain(..=i);
            return Some(KeyEvent::simple(KeyCode::Other));
        }
        i += 1;
    }
    if flush_incomplete {
        buf.drain(..);
        return Some(KeyEvent::simple(KeyCode::Other));
    }
    None
}

fn decode_csi(params: &str, final_byte: u8) -> KeyEvent {
    let mut parts = params.split(';');
    let first_param = parts.next().unwrap_or("");
    let modifier = parts
        .next()
        .and_then(|m| m.split(':').next())
        .and_then(|m| m.parse::<u8>().ok())
        .unwrap_or(1);
    let mod_bits = modifier.saturating_sub(1);
    let alt = (mod_bits & 0x02) != 0;
    let ctrl = (mod_bits & 0x04) != 0;

    let key = match final_byte {
        b'A' => KeyCode::ArrowUp,
        b'B' => KeyCode::ArrowDown,
        b'C' => KeyCode::ArrowRight,
        b'D' => KeyCode::ArrowLeft,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'~' => match first_param {
            "1" | "7" => KeyCode::Home,
            "4" | "8" => KeyCode::End,
            "5" => KeyCode::PageUp,
            "6" => KeyCode::PageDown,
            _ => KeyCode::Other,
        },
        // Kitty keyboard protocol / CSI u (e.g. `CSI 27 u`, `CSI 101;5 u`)
        b'u' => {
            let codepoint = first_param
                .split(':')
                .next()
                .and_then(|s| s.parse::<u32>().ok());
            match codepoint {
                Some(13) => KeyCode::Enter,
                Some(9) => KeyCode::Tab,
                Some(27) => KeyCode::Escape,
                Some(127) | Some(8) => KeyCode::Backspace,
                Some(cp) => char::from_u32(cp)
                    .filter(|c| !c.is_control())
                    .map_or(KeyCode::Other, KeyCode::Char),
                None => KeyCode::Other,
            }
        }
        _ => KeyCode::Other,
    };

    KeyEvent { key, ctrl, alt }
}

fn parse_ss3(buf: &mut Vec<u8>, flush_incomplete: bool) -> Option<KeyEvent> {
    if buf.len() < 3 {
        if flush_incomplete {
            buf.drain(..);
            return Some(KeyEvent::simple(KeyCode::Other));
        }
        return None;
    }
    let b = buf[2];
    buf.drain(..3);
    let key = match b {
        b'A' => KeyCode::ArrowUp,
        b'B' => KeyCode::ArrowDown,
        b'C' => KeyCode::ArrowRight,
        b'D' => KeyCode::ArrowLeft,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        _ => KeyCode::Other,
    };
    Some(KeyEvent::simple(key))
}

fn parse_utf8_char(buf: &mut Vec<u8>, flush_incomplete: bool) -> Option<KeyEvent> {
    let needed = utf8_char_width(buf[0]);
    if needed == 0 {
        buf.remove(0);
        return Some(KeyEvent::simple(KeyCode::Other));
    }
    if buf.len() < needed {
        if flush_incomplete {
            buf.drain(..);
            return Some(KeyEvent::simple(KeyCode::Other));
        }
        return None;
    }
    let slice: Vec<u8> = buf.drain(..needed).collect();
    let key = std::str::from_utf8(&slice)
        .ok()
        .and_then(|s| s.chars().next())
        .map_or(KeyCode::Other, KeyCode::Char);
    Some(KeyEvent::simple(key))
}

fn utf8_char_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if (first & 0xE0) == 0xC0 {
        2
    } else if (first & 0xF0) == 0xE0 {
        3
    } else if (first & 0xF8) == 0xF0 {
        4
    } else {
        0
    }
}

#[cfg(unix)]
mod platform {
    use std::cell::UnsafeCell;
    use std::io;
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::{Duration, Instant};

    use super::{RESTORE_SEQUENCE, TerminalSize};

    const TERMIOS_UNINIT: u8 = 0;
    const TERMIOS_WRITING: u8 = 1;
    const TERMIOS_READY: u8 = 2;

    struct SyncTermios(UnsafeCell<MaybeUninit<libc::termios>>);
    // SAFETY: Written at most once by the single thread that transitions `TERMIOS_STATE` from
    // `TERMIOS_UNINIT` to `TERMIOS_WRITING`, published with a `Release` store of `TERMIOS_READY`,
    // and only read after observing `TERMIOS_READY` with `Acquire` ordering.
    unsafe impl Sync for SyncTermios {}

    static SAVED_TERMIOS: SyncTermios = SyncTermios(UnsafeCell::new(MaybeUninit::uninit()));
    static TERMIOS_STATE: AtomicU8 = AtomicU8::new(TERMIOS_UNINIT);

    pub fn os_terminal_size() -> Option<TerminalSize> {
        let mut ws = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
        if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            Some(TerminalSize {
                width: usize::from(ws.ws_col),
                height: usize::from(ws.ws_row),
            })
        } else {
            None
        }
    }

    extern "C" fn terminal_signal_handler(sig: libc::c_int) {
        // Async-signal-safe calls only: atomic load, tcsetattr, write, signal, raise.
        if TERMIOS_STATE.load(Ordering::Acquire) == TERMIOS_READY {
            unsafe {
                let ptr = (*SAVED_TERMIOS.0.get()).as_ptr();
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, ptr);
            }
        }
        unsafe {
            let _ = libc::write(
                libc::STDOUT_FILENO,
                RESTORE_SEQUENCE.as_ptr().cast(),
                RESTORE_SEQUENCE.len(),
            );
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
    }

    pub fn install_terminal_guard() {
        let mut termios = MaybeUninit::<libc::termios>::zeroed();
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, termios.as_mut_ptr()) } == 0
            && TERMIOS_STATE
                .compare_exchange(
                    TERMIOS_UNINIT,
                    TERMIOS_WRITING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        {
            // SAFETY: The `compare_exchange` above guarantees exclusive write access while
            // `TERMIOS_STATE == TERMIOS_WRITING`, and readers only access `SAVED_TERMIOS` after
            // observing `TERMIOS_READY`.
            unsafe {
                (*SAVED_TERMIOS.0.get()).write(termios.assume_init());
            }
            TERMIOS_STATE.store(TERMIOS_READY, Ordering::Release);
        }
        let handler = terminal_signal_handler as *const () as libc::sighandler_t;
        unsafe {
            libc::signal(libc::SIGINT, handler);
            libc::signal(libc::SIGTERM, handler);
            libc::signal(libc::SIGHUP, handler);
        }
    }

    pub fn restore_console_modes() {}

    pub fn query_terminal_raw<F>(payload: &str, timeout: Duration, is_complete: F) -> Option<String>
    where
        F: Fn(&str) -> bool,
    {
        let mut saved = MaybeUninit::<libc::termios>::zeroed();
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, saved.as_mut_ptr()) } != 0 {
            return None;
        }
        let saved = unsafe { saved.assume_init() };
        let mut raw = saved;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
            return None;
        }

        struct TermiosGuard(libc::termios);
        impl Drop for TermiosGuard {
            fn drop(&mut self) {
                unsafe {
                    libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
                }
            }
        }
        let _guard = TermiosGuard(saved);

        let bytes = payload.as_bytes();
        let mut written = 0usize;
        while written < bytes.len() {
            let n = unsafe {
                libc::write(
                    libc::STDOUT_FILENO,
                    bytes[written..].as_ptr().cast(),
                    bytes.len() - written,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Some(String::new());
            }
            if n == 0 {
                return Some(String::new());
            }
            written += n as usize;
        }

        let mut reply = String::new();
        let deadline = Instant::now() + timeout;
        let mut chunk = [0u8; 256];
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };

        while !is_complete(&reply) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining_ms = deadline
                .saturating_duration_since(now)
                .as_millis()
                .min(i32::MAX as u128) as libc::c_int;
            if remaining_ms <= 0 {
                break;
            }
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
            if rc < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if rc == 0 {
                break;
            }
            let count =
                unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
            if count <= 0 {
                break;
            }
            reply.push_str(&String::from_utf8_lossy(&chunk[..count as usize]));
        }

        Some(reply)
    }

    pub struct RawModeHandle {
        saved: libc::termios,
    }

    impl RawModeHandle {
        pub fn enter() -> io::Result<Self> {
            let mut saved = MaybeUninit::<libc::termios>::zeroed();
            if unsafe { libc::tcgetattr(libc::STDIN_FILENO, saved.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let saved = unsafe { saved.assume_init() };
            let mut raw = saved;
            // Raw input: no echo, no canonical line buffering, deliver Ctrl-C/Ctrl-S/Ctrl-Q/Enter
            // directly as key events. Keep OPOST so normal `\r\n` output works consistently.
            raw.c_iflag &= !(libc::IXON | libc::ICRNL | libc::BRKINT | libc::INPCK | libc::ISTRIP);
            raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG | libc::IEXTEN);
            raw.c_cc[libc::VMIN] = 0;
            raw.c_cc[libc::VTIME] = 0;
            if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { saved })
        }

        pub fn read_into(&mut self, buf: &mut Vec<u8>, wait: Duration) -> io::Result<bool> {
            let wait_ms = wait.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    return Ok(false);
                }
                return Err(err);
            }
            if rc == 0 || (pfd.revents & libc::POLLIN) == 0 {
                return Ok(false);
            }
            let mut chunk = [0u8; 64];
            let count =
                unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
            if count < 0 {
                let err = io::Error::last_os_error();
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) {
                    return Ok(false);
                }
                return Err(err);
            }
            if count == 0 {
                return Ok(false);
            }
            buf.extend_from_slice(&chunk[..count as usize]);
            Ok(true)
        }
    }

    impl Drop for RawModeHandle {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.saved);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::mem::MaybeUninit;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleScreenBufferInfo,
        GetNumberOfConsoleInputEvents, GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    use super::{RESTORE_SEQUENCE, TerminalSize};

    static SAVED_STDIN_MODE: AtomicU32 = AtomicU32::new(0);
    static SAVED_STDOUT_MODE: AtomicU32 = AtomicU32::new(0);
    static MODES_SAVED: AtomicBool = AtomicBool::new(false);

    pub fn os_terminal_size() -> Option<TerminalSize> {
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info = MaybeUninit::<CONSOLE_SCREEN_BUFFER_INFO>::zeroed();
        if unsafe { GetConsoleScreenBufferInfo(handle, info.as_mut_ptr()) } == 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        let width = (info.srWindow.Right - info.srWindow.Left + 1).max(0) as usize;
        let height = (info.srWindow.Bottom - info.srWindow.Top + 1).max(0) as usize;
        if width > 0 && height > 0 {
            Some(TerminalSize { width, height })
        } else {
            None
        }
    }

    unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
        // Emit cursor-show and alt-screen exit while VT output processing is still active,
        // then restore the original console modes.
        let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if !stdout.is_null() && stdout != INVALID_HANDLE_VALUE {
            let mut written: u32 = 0;
            unsafe {
                let _ = WriteFile(
                    stdout,
                    RESTORE_SEQUENCE.as_ptr(),
                    RESTORE_SEQUENCE.len() as u32,
                    &mut written,
                    ptr::null_mut(),
                );
            }
        }
        restore_console_modes();
        // Return FALSE (0) so the default termination handler proceeds after cleanup.
        0
    }

    pub fn install_terminal_guard() {
        let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        let mut in_mode: u32 = 0;
        let mut out_mode: u32 = 0;
        let in_ok = !stdin.is_null()
            && stdin != INVALID_HANDLE_VALUE
            && unsafe { GetConsoleMode(stdin, &mut in_mode) } != 0;
        let out_ok = !stdout.is_null()
            && stdout != INVALID_HANDLE_VALUE
            && unsafe { GetConsoleMode(stdout, &mut out_mode) } != 0;
        if in_ok && out_ok && !MODES_SAVED.load(Ordering::Acquire) {
            SAVED_STDIN_MODE.store(in_mode, Ordering::Release);
            SAVED_STDOUT_MODE.store(out_mode, Ordering::Release);
            MODES_SAVED.store(true, Ordering::Release);
        }
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
        }
    }

    pub fn restore_console_modes() {
        if MODES_SAVED.load(Ordering::Acquire) {
            let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
            unsafe {
                if !stdin.is_null() && stdin != INVALID_HANDLE_VALUE {
                    let _ = SetConsoleMode(stdin, SAVED_STDIN_MODE.load(Ordering::Acquire));
                }
                if !stdout.is_null() && stdout != INVALID_HANDLE_VALUE {
                    let _ = SetConsoleMode(stdout, SAVED_STDOUT_MODE.load(Ordering::Acquire));
                }
            }
        }
    }

    pub fn query_terminal_raw<F>(payload: &str, timeout: Duration, is_complete: F) -> Option<String>
    where
        F: Fn(&str) -> bool,
    {
        let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if stdin.is_null()
            || stdin == INVALID_HANDLE_VALUE
            || stdout.is_null()
            || stdout == INVALID_HANDLE_VALUE
        {
            return None;
        }
        let mut saved_in: u32 = 0;
        let mut saved_out: u32 = 0;
        if unsafe { GetConsoleMode(stdin, &mut saved_in) } == 0 {
            return None;
        }
        if unsafe { GetConsoleMode(stdout, &mut saved_out) } == 0 {
            return None;
        }
        if unsafe { SetConsoleMode(stdin, ENABLE_VIRTUAL_TERMINAL_INPUT) } == 0 {
            return None;
        }
        if unsafe {
            SetConsoleMode(
                stdout,
                saved_out | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            )
        } == 0
        {
            unsafe {
                let _ = SetConsoleMode(stdin, saved_in);
            }
            return None;
        }

        struct ConsoleModeGuard {
            stdin: HANDLE,
            stdout: HANDLE,
            saved_in: u32,
            saved_out: u32,
        }
        impl Drop for ConsoleModeGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetConsoleMode(self.stdin, self.saved_in);
                    let _ = SetConsoleMode(self.stdout, self.saved_out);
                }
            }
        }
        let _guard = ConsoleModeGuard {
            stdin,
            stdout,
            saved_in,
            saved_out,
        };

        let bytes = payload.as_bytes();
        let mut written: u32 = 0;
        let write_ok = unsafe {
            WriteFile(
                stdout,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if write_ok == 0 || written as usize != bytes.len() {
            return Some(String::new());
        }

        let mut reply = String::new();
        let deadline = Instant::now() + timeout;
        let mut records: [INPUT_RECORD; 32] = unsafe { std::mem::zeroed() };
        let mut event_count: u32 = 0;
        let mut read_count: u32 = 0;

        while !is_complete(&reply) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining_ms = deadline
                .saturating_duration_since(now)
                .as_millis()
                .min(u32::MAX as u128) as u32;
            if remaining_ms == 0 {
                break;
            }
            if unsafe { WaitForSingleObject(stdin, remaining_ms) } != WAIT_OBJECT_0 {
                break;
            }
            if unsafe { GetNumberOfConsoleInputEvents(stdin, &mut event_count) } == 0 {
                break;
            }
            if event_count == 0 {
                continue;
            }
            if unsafe {
                ReadConsoleInputW(
                    stdin,
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut read_count,
                )
            } == 0
            {
                break;
            }
            for record in &records[..read_count as usize] {
                if u32::from(record.EventType) != KEY_EVENT {
                    continue;
                }
                let key_event = unsafe { record.Event.KeyEvent };
                if key_event.bKeyDown == 0 {
                    continue;
                }
                let code = unsafe { key_event.uChar.UnicodeChar };
                if code == 0 {
                    continue;
                }
                if let Some(ch) = char::from_u32(u32::from(code)) {
                    for _ in 0..key_event.wRepeatCount.max(1) {
                        reply.push(ch);
                    }
                }
            }
        }

        Some(reply)
    }

    pub struct RawModeHandle {
        stdin: HANDLE,
        stdout: HANDLE,
        saved_in: u32,
        saved_out: u32,
    }

    impl RawModeHandle {
        pub fn enter() -> io::Result<Self> {
            let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
            if stdin.is_null()
                || stdin == INVALID_HANDLE_VALUE
                || stdout.is_null()
                || stdout == INVALID_HANDLE_VALUE
            {
                return Err(io::Error::other("invalid Windows console handles"));
            }
            let mut saved_in: u32 = 0;
            let mut saved_out: u32 = 0;
            if unsafe { GetConsoleMode(stdin, &mut saved_in) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { GetConsoleMode(stdout, &mut saved_out) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { SetConsoleMode(stdin, ENABLE_VIRTUAL_TERMINAL_INPUT) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe {
                SetConsoleMode(
                    stdout,
                    saved_out | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
                )
            } == 0
            {
                unsafe {
                    let _ = SetConsoleMode(stdin, saved_in);
                }
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                stdin,
                stdout,
                saved_in,
                saved_out,
            })
        }

        pub fn read_into(
            &mut self,
            buf: &mut Vec<u8>,
            pending_high_surrogate: &mut Option<u16>,
            wait: Duration,
        ) -> io::Result<bool> {
            let wait_ms = wait.as_millis().clamp(1, u32::MAX as u128) as u32;
            if unsafe { WaitForSingleObject(self.stdin, wait_ms) } != WAIT_OBJECT_0 {
                return Ok(false);
            }
            let mut event_count: u32 = 0;
            if unsafe { GetNumberOfConsoleInputEvents(self.stdin, &mut event_count) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if event_count == 0 {
                return Ok(false);
            }
            let mut records: [INPUT_RECORD; 32] = unsafe { std::mem::zeroed() };
            let mut read_count: u32 = 0;
            if unsafe {
                ReadConsoleInputW(
                    self.stdin,
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut read_count,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }

            let before = buf.len();
            for record in &records[..read_count as usize] {
                if u32::from(record.EventType) != KEY_EVENT {
                    continue;
                }
                let key_event = unsafe { record.Event.KeyEvent };
                if key_event.bKeyDown == 0 {
                    continue;
                }
                let code = unsafe { key_event.uChar.UnicodeChar };
                let repeats = usize::from(key_event.wRepeatCount.max(1));
                if code != 0 {
                    if (0xD800..=0xDBFF).contains(&code) {
                        *pending_high_surrogate = Some(code);
                        continue;
                    }
                    if (0xDC00..=0xDFFF).contains(&code)
                        && let Some(high) = pending_high_surrogate.take()
                    {
                        let combined = 0x10000
                            + ((u32::from(high) - 0xD800) << 10)
                            + (u32::from(code) - 0xDC00);
                        if let Some(ch) = char::from_u32(combined) {
                            let mut utf8 = [0u8; 4];
                            let s = ch.encode_utf8(&mut utf8);
                            for _ in 0..repeats {
                                buf.extend_from_slice(s.as_bytes());
                            }
                        }
                        continue;
                    }
                    *pending_high_surrogate = None;
                    if let Some(ch) = char::from_u32(u32::from(code)) {
                        let mut utf8 = [0u8; 4];
                        let s = ch.encode_utf8(&mut utf8);
                        for _ in 0..repeats {
                            buf.extend_from_slice(s.as_bytes());
                        }
                    }
                } else {
                    *pending_high_surrogate = None;
                    // Fallback mapping when VT input emits virtual keys with UnicodeChar == 0.
                    let seq: Option<&[u8]> = match key_event.wVirtualKeyCode {
                        0x26 => Some(b"\x1b[A"),  // VK_UP
                        0x28 => Some(b"\x1b[B"),  // VK_DOWN
                        0x27 => Some(b"\x1b[C"),  // VK_RIGHT
                        0x25 => Some(b"\x1b[D"),  // VK_LEFT
                        0x21 => Some(b"\x1b[5~"), // VK_PRIOR (PageUp)
                        0x22 => Some(b"\x1b[6~"), // VK_NEXT (PageDown)
                        0x24 => Some(b"\x1b[H"),  // VK_HOME
                        0x23 => Some(b"\x1b[F"),  // VK_END
                        _ => None,
                    };
                    if let Some(bytes) = seq {
                        for _ in 0..repeats {
                            buf.extend_from_slice(bytes);
                        }
                    }
                }
            }

            Ok(buf.len() > before)
        }
    }

    impl Drop for RawModeHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = SetConsoleMode(self.stdin, self.saved_in);
                let _ = SetConsoleMode(self.stdout, self.saved_out);
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use std::io;
    use std::time::Duration;

    use super::TerminalSize;

    pub fn os_terminal_size() -> Option<TerminalSize> {
        None
    }
    pub fn install_terminal_guard() {}
    pub fn restore_console_modes() {}
    pub fn query_terminal_raw<F>(_: &str, _: Duration, _: F) -> Option<String>
    where
        F: Fn(&str) -> bool,
    {
        None
    }

    pub struct RawModeHandle;
    impl RawModeHandle {
        pub fn enter() -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "raw mode is unsupported on this platform",
            ))
        }
        pub fn read_into(&mut self, _: &mut Vec<u8>, _: Duration) -> io::Result<bool> {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn ansi_level_detection_respects_no_color_and_truecolor_signals() {
        assert_eq!(detect_ansi_level_with(false, env_map(&[])), AnsiLevel::None);
        assert_eq!(
            detect_ansi_level_with(
                true,
                env_map(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])
            ),
            AnsiLevel::None
        );
        assert_eq!(
            detect_ansi_level_with(true, env_map(&[("COLORTERM", "truecolor")])),
            AnsiLevel::Truecolor
        );
        assert_eq!(
            detect_ansi_level_with(true, env_map(&[("TERM_PROGRAM", "iTerm.app")])),
            AnsiLevel::Truecolor
        );
        assert_eq!(
            detect_ansi_level_with(true, env_map(&[("TERM_PROGRAM", "Apple_Terminal")])),
            AnsiLevel::Ansi256
        );
        assert_eq!(
            detect_ansi_level_with(true, env_map(&[("TERM", "xterm-256color")])),
            AnsiLevel::Ansi256
        );
        assert_eq!(
            detect_ansi_level_with(true, env_map(&[("TERM", "dumb")])),
            AnsiLevel::None
        );
    }

    #[test]
    fn parses_control_ascii_utf8_and_escape_keys() {
        let mut buf = b"\x10\x0e\x05\x14\x07\x13\x03\r\t\x7f?".to_vec();
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('p')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('n')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('e')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('t')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('g')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('s')));
        assert_eq!(parse_next_key(&mut buf, false), Some(KeyEvent::ctrl('c')));
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Enter))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Tab))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Backspace))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Char('?')))
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn parses_csi_ss3_utf8_and_bare_escape() {
        let mut buf = b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[5~\x1b[6~\x1b[H\x1b[F\x1bOH\x1bOF".to_vec();
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::ArrowUp))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::ArrowDown))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::ArrowRight))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::ArrowLeft))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::PageUp))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::PageDown))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Home))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::End))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::Home))
        );
        assert_eq!(
            parse_next_key(&mut buf, false),
            Some(KeyEvent::simple(KeyCode::End))
        );
        assert!(buf.is_empty());

        // CJK + emoji UTF-8
        let mut utf8_buf = "剪🎉".as_bytes().to_vec();
        assert_eq!(
            parse_next_key(&mut utf8_buf, false),
            Some(KeyEvent::simple(KeyCode::Char('剪')))
        );
        assert_eq!(
            parse_next_key(&mut utf8_buf, false),
            Some(KeyEvent::simple(KeyCode::Char('🎉')))
        );

        // Bare ESC waits unless flush_incomplete is true
        let mut esc_buf = vec![0x1B];
        assert_eq!(parse_next_key(&mut esc_buf, false), None);
        assert_eq!(
            parse_next_key(&mut esc_buf, true),
            Some(KeyEvent::simple(KeyCode::Escape))
        );

        // Alt+x
        let mut alt_buf = b"\x1bx".to_vec();
        assert_eq!(
            parse_next_key(&mut alt_buf, false),
            Some(KeyEvent::alt('x'))
        );

        // Kitty CSI u: Ctrl-E = `CSI 101;5u`
        let mut csi_u = b"\x1b[101;5u".to_vec();
        assert_eq!(parse_next_key(&mut csi_u, false), Some(KeyEvent::ctrl('e')));
    }
}
