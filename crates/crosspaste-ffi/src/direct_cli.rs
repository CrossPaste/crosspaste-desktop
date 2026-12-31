//! Direct CLI execution bridge (`--headless` and hidden `send-file`) exported through UniFFI
//! (macOS `CrossPaste`) and raw C ABI symbols (Windows thin `crosspaste-cli.exe` via
//! `LoadLibraryExW` + `GetProcAddress`) so desktop installers ship a single copy of
//! `crosspaste-app`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;
use std::str::FromStr;

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Initializes stderr tracing for foreground `--headless` runs invoked through `crosspaste-ffi`
/// (macOS `CrossPaste --headless` and Windows thin `crosspaste-cli.exe --headless`) while keeping
/// normal GUI runs quiet and avoiding `regex-automata` bloat.
fn init_headless_tracing() {
    let (targets, invalid) = match std::env::var("RUST_LOG") {
        Ok(raw) => match Targets::from_str(&raw) {
            Ok(targets) => (targets, None),
            Err(err) => (Targets::new().with_default(LevelFilter::INFO), Some(err)),
        },
        Err(std::env::VarError::NotPresent) => {
            (Targets::new().with_default(LevelFilter::INFO), None)
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("Warning: invalid non-UTF-8 RUST_LOG, falling back to info");
            (Targets::new().with_default(LevelFilter::INFO), None)
        }
    };

    let _ = tracing_subscriber::registry()
        .with(targets)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .try_init();

    if let Some(err) = invalid {
        tracing::warn!("invalid RUST_LOG, falling back to info: {err}");
    }
}

/// Runs the CrossPaste headless sync daemon in the foreground and returns its process exit code.
#[uniffi::export]
pub fn cli_run_headless() -> i32 {
    init_headless_tracing();
    crosspaste_ui_core::run_headless_exit_code()
}

/// Runs `crosspaste send-file <paste-id> <peer-id>` directly and returns its process exit code.
#[uniffi::export]
pub fn cli_run_send_file(paste_id: i64, peer_id: String) -> i32 {
    crosspaste_ui_core::run_send_file_exit_code(paste_id, &peer_id)
}

/// Raw C ABI entry point used by thin `crosspaste-cli` binaries (notably Windows
/// `crosspaste-cli.exe` loading sibling `crosspaste_ffi.dll`) to run `--headless` in-process
/// inside the caller's console session.
#[unsafe(no_mangle)]
pub extern "C" fn crosspaste_cli_run_headless() -> i32 {
    catch_unwind(|| {
        init_headless_tracing();
        crosspaste_ui_core::run_headless_exit_code()
    })
    .unwrap_or(crosspaste_ui_core::DIRECT_EXIT_ERROR)
}

/// Raw C ABI entry point used by thin `crosspaste-cli` binaries to run `send-file` in-process.
///
/// # Safety
/// `peer_id_ptr` must be valid for reads of `peer_id_len` bytes of UTF-8 (or null when
/// `peer_id_len == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crosspaste_cli_run_send_file(
    paste_id: i64,
    peer_id_ptr: *const u8,
    peer_id_len: usize,
) -> i32 {
    if peer_id_ptr.is_null() || peer_id_len == 0 {
        eprintln!("Error: {}", crosspaste_ui_core::SEND_FILE_USAGE);
        return crosspaste_ui_core::DIRECT_EXIT_USAGE;
    }
    let bytes = unsafe { slice::from_raw_parts(peer_id_ptr, peer_id_len) };
    let Ok(peer_id) = std::str::from_utf8(bytes) else {
        eprintln!("Error: peer-id must be valid UTF-8");
        return crosspaste_ui_core::DIRECT_EXIT_USAGE;
    };
    catch_unwind(AssertUnwindSafe(|| {
        crosspaste_ui_core::run_send_file_exit_code(paste_id, peer_id)
    }))
    .unwrap_or(crosspaste_ui_core::DIRECT_EXIT_ERROR)
}
