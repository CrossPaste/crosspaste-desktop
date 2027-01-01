//! Direct and foreground headless service commands (`--headless`, `send-file`).
//!
//! When built with `feature = "embedded-daemon"` (default for `cargo build` / `cargo test` and
//! standalone headless binaries), executes `crosspaste_app::cli::direct` in-process.
//! When built as a thin desktop CLI (`--no-default-features`), delegates to the sibling desktop
//! host binary (macOS `CrossPaste`, Linux `crosspaste-linux`) or sibling `crosspaste_ffi.dll`
//! (Windows) so desktop installers never ship a second duplicate copy of `crosspaste-app`.

use std::ffi::OsString;
#[cfg(any(not(feature = "embedded-daemon"), test))]
use std::fs;
#[cfg(any(not(feature = "embedded-daemon"), test))]
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::send_command;

#[cfg(not(feature = "embedded-daemon"))]
use super::EXIT_ERROR;
use super::{EXIT_USAGE, SendFileArgs};

pub(super) fn run_direct_send_file(args: SendFileArgs) -> ExitCode {
    let parsed = match send_command::parse([
        OsString::from("crosspaste"),
        OsString::from(send_command::SEND_COMMAND),
        OsString::from(args.paste_id.to_string()),
        OsString::from(args.peer_id),
    ]) {
        Ok(Some(cmd)) => cmd,
        Ok(None) => return ExitCode::from(EXIT_USAGE),
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    #[cfg(feature = "embedded-daemon")]
    {
        crosspaste_app::cli::direct::run_send_file(parsed.paste_id(), parsed.peer())
    }

    #[cfg(not(feature = "embedded-daemon"))]
    {
        delegate_send_file(parsed.paste_id(), parsed.peer())
    }
}

pub(super) fn run_headless() -> ExitCode {
    #[cfg(feature = "embedded-daemon")]
    {
        crosspaste_app::logging::init_early_stderr();
        crosspaste_app::cli::direct::run_headless()
    }

    #[cfg(not(feature = "embedded-daemon"))]
    {
        delegate_headless()
    }
}

#[cfg(any(all(not(feature = "embedded-daemon"), target_os = "macos"), test))]
fn is_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    false
}

/// Resolves the macOS host binary (`CrossPaste.app/Contents/MacOS/CrossPaste`) relative to the
/// running CLI binary (refusing to return the CLI binary itself).
#[cfg(any(all(not(feature = "embedded-daemon"), target_os = "macos"), test))]
fn resolve_macos_host_binary_from_exe(resolved_exe: &Path) -> Option<PathBuf> {
    let bin_dir = resolved_exe.parent()?;
    // Packaged app bundle: Contents/Resources/bin/crosspaste-cli -> Contents/MacOS/CrossPaste
    if let Some(contents_dir) = bin_dir.parent().and_then(Path::parent) {
        let candidate = contents_dir.join("MacOS").join("CrossPaste");
        if candidate.is_file() && !is_same_file(&candidate, resolved_exe) {
            return Some(candidate);
        }
    }
    // Flat dev build directory alongside CrossPaste executable.
    let sibling = bin_dir.join("CrossPaste");
    if sibling.is_file() && !is_same_file(&sibling, resolved_exe) {
        return Some(sibling);
    }
    let standard = PathBuf::from("/Applications/CrossPaste.app/Contents/MacOS/CrossPaste");
    if standard.is_file() && !is_same_file(&standard, resolved_exe) {
        return Some(standard);
    }
    None
}

/// Resolves the Windows sibling `crosspaste_ffi.dll` relative to the running `crosspaste-cli.exe`
/// (Installer/MSIX `bin\crosspaste-cli.exe -> crosspaste_ffi.dll`, Portable ZIP
/// `app\bin\crosspaste-cli.exe -> bin\crosspaste_ffi.dll`, or flat dev directory).
/// Never searches the current working directory or `PATH`.
#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
fn resolve_windows_ffi_dll_from_exe(resolved_exe: &Path) -> Option<PathBuf> {
    let bin_dir = resolved_exe.parent()?;
    let candidates = [
        // Inno Setup & MSIX: <root>\bin\crosspaste-cli.exe -> <root>\crosspaste_ffi.dll
        bin_dir.parent().map(|root| root.join("crosspaste_ffi.dll")),
        // Portable ZIP: <root>\app\bin\crosspaste-cli.exe -> <root>\bin\crosspaste_ffi.dll
        bin_dir
            .parent()
            .and_then(Path::parent)
            .map(|root| root.join("bin").join("crosspaste_ffi.dll")),
        // Flat dev build directory
        Some(bin_dir.join("crosspaste_ffi.dll")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|candidate| candidate.is_file())
}

/// Computes an optional AppImage `LD_LIBRARY_PATH` entry when `crosspaste-linux` resides inside
/// an unpatched AppDir (`<appdir>/usr/bin/crosspaste-linux` alongside `<appdir>/usr/lib/libgtk-4.so.1`
/// without `.rpath-patched`).
#[cfg(any(all(not(feature = "embedded-daemon"), target_os = "linux"), test))]
fn resolve_linux_appimage_lib_dir(host_bin: &Path) -> Option<PathBuf> {
    let bin_dir = host_bin.parent()?;
    let lib_dir = bin_dir.parent()?.join("lib");
    if lib_dir.join("libgtk-4.so.1").is_file() && !lib_dir.join(".rpath-patched").is_file() {
        Some(lib_dir)
    } else {
        None
    }
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "macos"))]
fn delegate_headless() -> ExitCode {
    exec_macos_host(&["--headless"])
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "macos"))]
fn delegate_send_file(paste_id: i64, peer: &str) -> ExitCode {
    let id = paste_id.to_string();
    exec_macos_host(&[send_command::SEND_COMMAND, &id, peer])
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "macos"))]
fn exec_macos_host(args: &[&str]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let Ok(exe) = std::env::current_exe() else {
        eprintln!("Error: unable to determine current CLI executable path");
        return ExitCode::from(EXIT_ERROR);
    };
    let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
    let Some(host_bin) = resolve_macos_host_binary_from_exe(&resolved_exe) else {
        eprintln!(
            "Error: CrossPaste host executable not found beside '{}'. \
             Reinstall CrossPaste.app or build a standalone binary with `embedded-daemon`.",
            resolved_exe.display()
        );
        return ExitCode::from(EXIT_ERROR);
    };
    let err = Command::new(&host_bin).args(args).exec();
    eprintln!(
        "Error: failed to execute CrossPaste host '{}': {err}",
        host_bin.display()
    );
    ExitCode::from(EXIT_ERROR)
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "linux"))]
fn delegate_headless() -> ExitCode {
    exec_linux_host(&["--headless"])
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "linux"))]
fn delegate_send_file(paste_id: i64, peer: &str) -> ExitCode {
    let id = paste_id.to_string();
    exec_linux_host(&[send_command::SEND_COMMAND, &id, peer])
}

#[cfg(all(not(feature = "embedded-daemon"), target_os = "linux"))]
fn exec_linux_host(args: &[&str]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let Ok(exe) = std::env::current_exe() else {
        eprintln!("Error: unable to determine current CLI executable path");
        return ExitCode::from(EXIT_ERROR);
    };
    let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
    let Some(host_bin) = crate::discovery::resolve_linux_gui_binary_from_exe(&resolved_exe) else {
        eprintln!(
            "Error: CrossPaste host binary (`crosspaste-linux`) not found beside '{}'. \
             Install the full CrossPaste package or build a standalone binary with `embedded-daemon`.",
            resolved_exe.display()
        );
        return ExitCode::from(EXIT_ERROR);
    };
    let mut cmd = Command::new(&host_bin);
    cmd.args(args);
    if let Some(lib_dir) = resolve_linux_appimage_lib_dir(&host_bin) {
        let mut combined = lib_dir.into_os_string();
        if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH")
            && !existing.is_empty()
        {
            combined.push(":");
            combined.push(existing);
        }
        cmd.env("LD_LIBRARY_PATH", combined);
    }
    let err = cmd.exec();
    eprintln!(
        "Error: failed to execute CrossPaste host '{}': {err}",
        host_bin.display()
    );
    ExitCode::from(EXIT_ERROR)
}

#[cfg(all(not(feature = "embedded-daemon"), windows))]
fn delegate_headless() -> ExitCode {
    invoke_windows_ffi_dll(|module| {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        type HeadlessFn = extern "C" fn() -> i32;
        let sym = unsafe { GetProcAddress(module, c"crosspaste_cli_run_headless".as_ptr().cast()) };
        let Some(func) = sym else {
            eprintln!("Error: crosspaste_ffi.dll does not export crosspaste_cli_run_headless");
            return EXIT_ERROR as i32;
        };
        let run: HeadlessFn = unsafe { std::mem::transmute(func) };
        run()
    })
}

#[cfg(all(not(feature = "embedded-daemon"), windows))]
fn delegate_send_file(paste_id: i64, peer: &str) -> ExitCode {
    invoke_windows_ffi_dll(|module| {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        type SendFileFn = unsafe extern "C" fn(i64, *const u8, usize) -> i32;
        let sym =
            unsafe { GetProcAddress(module, c"crosspaste_cli_run_send_file".as_ptr().cast()) };
        let Some(func) = sym else {
            eprintln!("Error: crosspaste_ffi.dll does not export crosspaste_cli_run_send_file");
            return EXIT_ERROR as i32;
        };
        let run: SendFileFn = unsafe { std::mem::transmute(func) };
        unsafe { run(paste_id, peer.as_ptr(), peer.len()) }
    })
}

#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
fn strip_windows_verbatim_prefix_wide(wide: Vec<u16>) -> Vec<u16> {
    // `std::fs::canonicalize` on Windows returns extended-length verbatim paths (`\\?\C:\...` or
    // `\\?\UNC\server\share\...`). `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`
    // rejects verbatim `\\?\` paths with `ERROR_INVALID_PARAMETER`, so normalize drive and UNC
    // verbatim paths back to standard Win32 paths while preserving non-drive device prefixes
    // (such as `\\?\Volume{...}\`).
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const VERBATIM_UNC: [u16; 8] = [
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];

    if wide.len() > VERBATIM_UNC.len()
        && wide[..4] == VERBATIM
        && wide[4..8]
            .iter()
            .zip(&VERBATIM_UNC[4..8])
            .all(|(&a, &b)| u8::try_from(a).is_ok_and(|c| c.to_ascii_uppercase() as u16 == b))
    {
        let mut normalized = Vec::with_capacity(wide.len() - 6);
        normalized.push(b'\\' as u16);
        normalized.push(b'\\' as u16);
        normalized.extend_from_slice(&wide[8..]);
        return normalized;
    }

    if wide.len() >= 7
        && wide[..4] == VERBATIM
        && u8::try_from(wide[4]).is_ok_and(|c| c.is_ascii_alphabetic())
        && wide[5] == b':' as u16
        && wide[6] == b'\\' as u16
    {
        return wide[4..].to_vec();
    }

    wide
}

#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
const WINDOWS_MAX_PATH_UTF16: usize = 260;

#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
fn is_windows_verbatim_wide(wide: &[u16]) -> bool {
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    wide.len() >= 4 && wide[..4] == VERBATIM
}

#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowsDllLoadAttempt {
    wide_nul: Vec<u16>,
    use_altered_search_path: bool,
}

/// Builds an ordered list of `LoadLibraryExW` attempts for loading sibling `crosspaste_ffi.dll`.
///
/// - Prefers `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` with a
///   normalized non-verbatim `< MAX_PATH` path so dependency lookup stays scoped to the DLL's
///   directory and Windows system directories (never CWD/`PATH`).
/// - When `fs::canonicalize` produces a volume-GUID path (`\\?\Volume{...}\`) or a deep
///   non-ASCII/space path (`>= 260` UTF-16 code units), tries a non-canonicalized `< MAX_PATH`
///   sibling first (if present), then the normalized path (which succeeds when `LongPathsEnabled`
///   is active), and finally falls back to the verbatim path with `LOAD_WITH_ALTERED_SEARCH_PATH`
///   because `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` rejects `\\?\` paths with
///   `ERROR_INVALID_PARAMETER`.
#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
fn build_windows_dll_load_plan<F>(
    canonical_wide: Vec<u16>,
    resolve_raw_fallback: F,
) -> Vec<WindowsDllLoadAttempt>
where
    F: FnOnce() -> Option<Vec<u16>>,
{
    let mut plan = Vec::new();
    let push_unique = |plan: &mut Vec<WindowsDllLoadAttempt>,
                       mut wide: Vec<u16>,
                       use_altered_search_path: bool| {
        if wide.last() != Some(&0) {
            wide.push(0);
        }
        let attempt = WindowsDllLoadAttempt {
            wide_nul: wide,
            use_altered_search_path,
        };
        if !plan.contains(&attempt) {
            plan.push(attempt);
        }
    };

    let stripped = strip_windows_verbatim_prefix_wide(canonical_wide.clone());
    let stripped_is_verbatim = is_windows_verbatim_wide(&stripped);
    let stripped_fits_max_path = !stripped_is_verbatim && stripped.len() < WINDOWS_MAX_PATH_UTF16;

    if stripped_fits_max_path {
        push_unique(&mut plan, stripped, false);
        return plan;
    }

    if let Some(raw_wide) = resolve_raw_fallback() {
        let raw_stripped = strip_windows_verbatim_prefix_wide(raw_wide);
        if !is_windows_verbatim_wide(&raw_stripped) && raw_stripped.len() < WINDOWS_MAX_PATH_UTF16 {
            push_unique(&mut plan, raw_stripped, false);
        }
    }

    if !stripped_is_verbatim {
        push_unique(&mut plan, stripped, false);
    }

    push_unique(&mut plan, canonical_wide, true);
    plan
}

/// Formats a user-facing error when `LoadLibraryExW` fails to load `crosspaste_ffi.dll`,
/// stripping noisy `\\?\` prefixes and surfacing actionable hints for missing runtime dependencies
/// (`ERROR_MOD_NOT_FOUND` = 126) or architecture mismatches (`ERROR_BAD_EXE_FORMAT` = 193).
#[cfg(any(all(not(feature = "embedded-daemon"), windows), test))]
fn format_windows_dll_load_error(
    dll_path: &Path,
    raw_os_error: Option<i32>,
    err_display: &str,
) -> String {
    let raw_display = dll_path.to_string_lossy();
    let display_path = if let Some(rest) = raw_display.strip_prefix(r"\\?\") {
        if rest.len() > 4
            && rest
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
        {
            format!(r"\\{}", &rest[4..])
        } else if rest.len() >= 3
            && rest.as_bytes()[0].is_ascii_alphabetic()
            && rest.as_bytes()[1] == b':'
            && rest.as_bytes()[2] == b'\\'
        {
            rest.to_owned()
        } else {
            raw_display.into_owned()
        }
    } else {
        raw_display.into_owned()
    };

    match raw_os_error {
        Some(126) => format!(
            "Error: failed to load '{display_path}': {err_display} \
             (a required native dependency may be missing; try reinstalling CrossPaste or installing the Microsoft Visual C++ Redistributable)"
        ),
        Some(193) => format!(
            "Error: failed to load '{display_path}': {err_display} \
             (architecture mismatch between crosspaste-cli.exe and crosspaste_ffi.dll; try reinstalling CrossPaste)"
        ),
        _ => format!("Error: failed to load '{display_path}': {err_display}"),
    }
}

#[cfg(all(not(feature = "embedded-daemon"), windows))]
fn invoke_windows_ffi_dll<F>(call: F) -> ExitCode
where
    F: FnOnce(windows_sys::Win32::Foundation::HMODULE) -> i32,
{
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
    };

    let Ok(exe) = std::env::current_exe() else {
        eprintln!("Error: unable to determine current CLI executable path");
        return ExitCode::from(EXIT_ERROR);
    };
    let resolved_exe = fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    let Some(dll_path) = resolve_windows_ffi_dll_from_exe(&resolved_exe) else {
        eprintln!(
            "Error: crosspaste_ffi.dll not found beside '{}'. \
             Reinstall CrossPaste or build a standalone binary with `embedded-daemon`.",
            resolved_exe.display()
        );
        return ExitCode::from(EXIT_ERROR);
    };
    let plan = build_windows_dll_load_plan(dll_path.as_os_str().encode_wide().collect(), || {
        if exe == resolved_exe {
            return None;
        }
        resolve_windows_ffi_dll_from_exe(&exe)
            .filter(|raw_dll| raw_dll != &dll_path)
            .map(|raw_dll| raw_dll.as_os_str().encode_wide().collect())
    });

    let mut loaded_module = std::ptr::null_mut();
    let mut last_error: Option<std::io::Error> = None;
    for attempt in &plan {
        let flags = if attempt.use_altered_search_path {
            LOAD_WITH_ALTERED_SEARCH_PATH
        } else {
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
        };
        let module =
            unsafe { LoadLibraryExW(attempt.wide_nul.as_ptr(), std::ptr::null_mut(), flags) };
        if !module.is_null() {
            loaded_module = module;
            break;
        }
        last_error = Some(std::io::Error::last_os_error());
    }

    if loaded_module.is_null() {
        let err = last_error.unwrap_or_else(std::io::Error::last_os_error);
        eprintln!(
            "{}",
            format_windows_dll_load_error(&dll_path, err.raw_os_error(), &err.to_string())
        );
        return ExitCode::from(EXIT_ERROR);
    }
    // Intentionally leave `crosspaste_ffi.dll` mapped until process exit: unloading a Rust DLL
    // with worker threads / TLS state via `FreeLibrary` right before exit can deadlock under the
    // Windows loader lock.
    let code = call(loaded_module);
    ExitCode::from(u8::try_from(code).unwrap_or(EXIT_ERROR))
}

#[cfg(all(
    not(feature = "embedded-daemon"),
    not(any(target_os = "macos", target_os = "linux", windows))
))]
fn delegate_headless() -> ExitCode {
    eprintln!("Error: --headless requires a build with the `embedded-daemon` feature on this OS");
    ExitCode::from(EXIT_ERROR)
}

#[cfg(all(
    not(feature = "embedded-daemon"),
    not(any(target_os = "macos", target_os = "linux", windows))
))]
fn delegate_send_file(_paste_id: i64, _peer: &str) -> ExitCode {
    eprintln!("Error: send-file requires a build with the `embedded-daemon` feature on this OS");
    ExitCode::from(EXIT_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_macos_app_bundle_host_binary() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("CrossPaste.app");
        let cli = app.join("Contents/Resources/bin/crosspaste-cli");
        let host = app.join("Contents/MacOS/CrossPaste");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::create_dir_all(host.parent().unwrap()).unwrap();
        fs::write(&cli, b"cli").unwrap();
        fs::write(&host, b"host").unwrap();

        assert_eq!(resolve_macos_host_binary_from_exe(&cli), Some(host));
    }

    #[test]
    fn resolves_windows_ffi_dll_for_installer_msix_and_portable_zip_layouts() {
        let installer_root = tempfile::tempdir().unwrap();
        let installer_cli = installer_root.path().join("bin/crosspaste-cli.exe");
        let installer_dll = installer_root.path().join("crosspaste_ffi.dll");
        fs::create_dir_all(installer_cli.parent().unwrap()).unwrap();
        fs::write(&installer_cli, b"cli").unwrap();
        fs::write(&installer_dll, b"dll").unwrap();
        assert_eq!(
            resolve_windows_ffi_dll_from_exe(&installer_cli),
            Some(installer_dll)
        );

        let portable_root = tempfile::tempdir().unwrap();
        let portable_cli = portable_root.path().join("app/bin/crosspaste-cli.exe");
        let portable_dll = portable_root.path().join("bin/crosspaste_ffi.dll");
        fs::create_dir_all(portable_cli.parent().unwrap()).unwrap();
        fs::create_dir_all(portable_dll.parent().unwrap()).unwrap();
        fs::write(&portable_cli, b"cli").unwrap();
        fs::write(&portable_dll, b"dll").unwrap();
        assert_eq!(
            resolve_windows_ffi_dll_from_exe(&portable_cli),
            Some(portable_dll)
        );
    }

    #[test]
    fn detects_unpatched_linux_appimage_lib_dir_only_without_rpath_marker() {
        let appdir = tempfile::tempdir().unwrap();
        let host = appdir.path().join("usr/bin/crosspaste-linux");
        let lib_dir = appdir.path().join("usr/lib");
        fs::create_dir_all(host.parent().unwrap()).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();
        fs::write(&host, b"host").unwrap();
        fs::write(lib_dir.join("libgtk-4.so.1"), b"gtk").unwrap();

        assert_eq!(resolve_linux_appimage_lib_dir(&host), Some(lib_dir.clone()));

        fs::write(lib_dir.join(".rpath-patched"), b"").unwrap();
        assert_eq!(resolve_linux_appimage_lib_dir(&host), None);
    }

    #[test]
    fn normalizes_windows_verbatim_paths_for_load_library_ex() {
        let to_utf16 = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let from_utf16 = |w: Vec<u16>| String::from_utf16(&w).unwrap();

        assert_eq!(
            from_utf16(strip_windows_verbatim_prefix_wide(to_utf16(
                r"\\?\C:\Program Files\CrossPaste\crosspaste_ffi.dll"
            ))),
            r"C:\Program Files\CrossPaste\crosspaste_ffi.dll"
        );
        assert_eq!(
            from_utf16(strip_windows_verbatim_prefix_wide(to_utf16(
                r"\\?\UNC\fileserver\share\CrossPaste\crosspaste_ffi.dll"
            ))),
            r"\\fileserver\share\CrossPaste\crosspaste_ffi.dll"
        );
        assert_eq!(
            from_utf16(strip_windows_verbatim_prefix_wide(to_utf16(
                r"C:\CrossPaste\crosspaste_ffi.dll"
            ))),
            r"C:\CrossPaste\crosspaste_ffi.dll"
        );
        assert_eq!(
            from_utf16(strip_windows_verbatim_prefix_wide(to_utf16(
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\crosspaste_ffi.dll"
            ))),
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\crosspaste_ffi.dll"
        );
    }

    #[test]
    fn windows_dll_load_plan_handles_non_ascii_volume_guid_and_long_paths() {
        let to_utf16 = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let from_nul_utf16 = |w: &[u16]| {
            assert_eq!(w.last(), Some(&0));
            String::from_utf16(&w[..w.len() - 1]).unwrap()
        };

        // 1. Standard non-ASCII + space path (< MAX_PATH): single secure DLL-load-dir attempt
        //    and the lazy raw-fallback resolver must NOT be invoked.
        let mut fallback_called = false;
        let normal = build_windows_dll_load_plan(
            to_utf16(r"\\?\C:\Users\测试 用户\Cross Paste\crosspaste_ffi.dll"),
            || {
                fallback_called = true;
                None
            },
        );
        assert!(!fallback_called);
        assert_eq!(normal.len(), 1);
        assert!(!normal[0].use_altered_search_path);
        assert_eq!(
            from_nul_utf16(&normal[0].wide_nul),
            r"C:\Users\测试 用户\Cross Paste\crosspaste_ffi.dll"
        );

        // 2. Volume GUID path with a normal drive-letter raw fallback: tries drive-letter path
        //    with secure flags first, then falls back to volume GUID with altered search path.
        let volume_plan = build_windows_dll_load_plan(
            to_utf16(
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\CrossPaste\crosspaste_ffi.dll",
            ),
            || Some(to_utf16(r"D:\CrossPaste\crosspaste_ffi.dll")),
        );
        assert_eq!(volume_plan.len(), 2);
        assert!(!volume_plan[0].use_altered_search_path);
        assert_eq!(
            from_nul_utf16(&volume_plan[0].wide_nul),
            r"D:\CrossPaste\crosspaste_ffi.dll"
        );
        assert!(volume_plan[1].use_altered_search_path);
        assert_eq!(
            from_nul_utf16(&volume_plan[1].wide_nul),
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\CrossPaste\crosspaste_ffi.dll"
        );

        // 3. Long path (>= 260 UTF-16 code units): tries stripped path first (for LongPathsEnabled),
        //    then falls back to verbatim path with LOAD_WITH_ALTERED_SEARCH_PATH.
        let deep = format!(r"\\?\C:\{}\crosspaste_ffi.dll", "目录/".repeat(90));
        let long_plan = build_windows_dll_load_plan(to_utf16(&deep), || None);
        assert_eq!(long_plan.len(), 2);
        assert!(!long_plan[0].use_altered_search_path);
        assert_eq!(from_nul_utf16(&long_plan[0].wide_nul), &deep[4..]);
        assert!(long_plan[1].use_altered_search_path);
        assert_eq!(from_nul_utf16(&long_plan[1].wide_nul), deep);
    }

    #[test]
    fn windows_dll_load_error_formats_clean_path_and_actionable_hints() {
        let missing_dep = format_windows_dll_load_error(
            Path::new(r"\\?\C:\Program Files\CrossPaste\crosspaste_ffi.dll"),
            Some(126),
            "The specified module could not be found. (os error 126)",
        );
        assert!(missing_dep.contains(r"'C:\Program Files\CrossPaste\crosspaste_ffi.dll'"));
        assert!(!missing_dep.contains(r"\\?\"));
        assert!(missing_dep.contains("Visual C++ Redistributable"));

        // Non-ASCII first directory component immediately after `<drive>:\` must never panic.
        let cjk_root = format_windows_dll_load_error(
            Path::new(r"\\?\D:\应用\CrossPaste\crosspaste_ffi.dll"),
            Some(126),
            "os error 126",
        );
        assert!(cjk_root.contains(r"'D:\应用\CrossPaste\crosspaste_ffi.dll'"));
        let accented_root = format_windows_dll_load_error(
            Path::new(r"\\?\C:\équipe\CrossPaste\crosspaste_ffi.dll"),
            Some(5),
            "access denied",
        );
        assert!(accented_root.contains(r"'C:\équipe\CrossPaste\crosspaste_ffi.dll'"));

        let bad_arch = format_windows_dll_load_error(
            Path::new(r"\\?\UNC\server\share\CrossPaste\crosspaste_ffi.dll"),
            Some(193),
            "%1 is not a valid Win32 application. (os error 193)",
        );
        assert!(bad_arch.contains(r"'\\server\share\CrossPaste\crosspaste_ffi.dll'"));
        assert!(bad_arch.contains("architecture mismatch"));
    }
}
