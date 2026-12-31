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

#[cfg(all(not(feature = "embedded-daemon"), windows))]
fn invoke_windows_ffi_dll<F>(call: F) -> ExitCode
where
    F: FnOnce(windows_sys::Win32::Foundation::HMODULE) -> i32,
{
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };

    let Ok(exe) = std::env::current_exe() else {
        eprintln!("Error: unable to determine current CLI executable path");
        return ExitCode::from(EXIT_ERROR);
    };
    let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
    let Some(dll_path) = resolve_windows_ffi_dll_from_exe(&resolved_exe) else {
        eprintln!(
            "Error: crosspaste_ffi.dll not found beside '{}'. \
             Reinstall CrossPaste or build a standalone binary with `embedded-daemon`.",
            resolved_exe.display()
        );
        return ExitCode::from(EXIT_ERROR);
    };
    let mut wide = strip_windows_verbatim_prefix_wide(dll_path.as_os_str().encode_wide().collect());
    wide.push(0);
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    if module.is_null() {
        let err = std::io::Error::last_os_error();
        eprintln!("Error: failed to load '{}': {err}", dll_path.display());
        return ExitCode::from(EXIT_ERROR);
    }
    // Intentionally leave `crosspaste_ffi.dll` mapped until process exit: unloading a Rust DLL
    // with worker threads / TLS state via `FreeLibrary` right before exit can deadlock under the
    // Windows loader lock.
    let code = call(module);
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
}
