//! Shared bundled/dev CLI binary resolution across macOS, Windows, and Linux.
//!
//! Used by both `NativeMessagingHostService` (in `crosspaste-app`) and the Settings CLI-tool /
//! plugin runners (in `crosspaste-ui-core`) so packaged bundle layouts, Linux AppImage outer
//! paths, Windows MSIX execution aliases, and Cargo dev builds share one source of truth.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Whether `path` sits inside an installed MSIX package payload (`\WindowsApps\`).
pub fn is_msix_payload_path(path: &str) -> bool {
    let normalized = path.replace('/', "\\").to_ascii_lowercase();
    normalized.contains("\\windowsapps\\")
}

/// Resolves the directly executable CLI binary path for the current app installation or dev build.
///
/// Always returns a binary that runs the CLI directly when invoked as `"$CROSSPASTE_CLI" ...`
/// (including inside a Linux AppImage, where plugins execute `$CROSSPASTE_CLI` without `--cli`).
/// For user-facing persistent CLI symlink installation on Linux, use
/// [`resolve_installable_cli_binary`].
pub fn resolve_default_cli_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CROSSPASTE_CLI_BINARY") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(path);
        }
    }

    let current_exe = std::env::current_exe().ok();
    resolve_cli_binary_from_exe(current_exe.as_deref())
}

/// Resolves the persistent CLI target used for shell/symlink installation (`inspect_cli_tool` /
/// `install_cli_tool`).
///
/// Inside a Linux AppImage, returns the validated outer `$APPIMAGE` path so
/// `~/.local/bin/crosspaste` remains valid after unmount and reuses `AppRun`'s `ARGV0=crosspaste`
/// dispatch. Everywhere else, matches [`resolve_default_cli_binary`].
pub fn resolve_installable_cli_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CROSSPASTE_CLI_BINARY") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(path);
        }
    }

    let current_exe = std::env::current_exe().ok();
    #[cfg(target_os = "linux")]
    if let Some(appimage) = resolve_appimage_cli_binary(
        current_exe.as_deref(),
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
    ) {
        return Some(appimage);
    }

    resolve_cli_binary_from_exe(current_exe.as_deref())
}

/// Resolved executable target for registering Chrome's Native Messaging Host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeMessagingCliTarget {
    /// Directly invokable native CLI binary (`crosspaste-cli` / `crosspaste-cli.exe` / `crosspaste`).
    DirectBinary(PathBuf),
    /// Outer Linux AppImage executable that dispatches `--cli native-messaging-host` via `AppRun`.
    LinuxAppImage(PathBuf),
}

/// Resolves the persistent CLI binary for Chrome Native Messaging Host registration.
///
/// - Respects `CROSSPASTE_CLI_BINARY` when explicitly configured.
/// - On Linux AppImage, resolves the persistent outer `$APPIMAGE` so the host remains valid after
///   the ephemeral `/tmp/.mount_*` directory unmounts.
/// - On Windows MSIX (`\WindowsApps\`), prefers the user-accessible Execution Alias under
///   `%LOCALAPPDATA%\Microsoft\WindowsApps\crosspaste-cli.exe` so Chrome can execute it cleanly
///   across Store updates, falling back to the resolved binary path.
/// - On Windows dev builds, accepts both `crosspaste-cli.exe` and `crosspaste.exe`.
pub fn resolve_native_messaging_cli_target() -> Option<NativeMessagingCliTarget> {
    if let Ok(explicit) = std::env::var("CROSSPASTE_CLI_BINARY") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(NativeMessagingCliTarget::DirectBinary(path));
        }
    }

    let current_exe = std::env::current_exe().ok();
    #[cfg(target_os = "linux")]
    if let Some(appimage) = resolve_appimage_cli_binary(
        current_exe.as_deref(),
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
    ) {
        return Some(NativeMessagingCliTarget::LinuxAppImage(appimage));
    }

    let cli_names: &[&str] = if cfg!(windows) {
        &["crosspaste-cli.exe", "crosspaste.exe"]
    } else {
        &["crosspaste-cli", "crosspaste"]
    };

    let resolved = resolve_cli_binary_from_exe_with_names(current_exe.as_deref(), cli_names)?;

    #[cfg(windows)]
    if is_msix_payload_path(&resolved.to_string_lossy())
        && let Some(alias) = resolve_windows_msix_execution_alias()
    {
        return Some(NativeMessagingCliTarget::DirectBinary(alias));
    }

    Some(NativeMessagingCliTarget::DirectBinary(resolved))
}

#[cfg(any(windows, test))]
pub fn resolve_windows_msix_execution_alias_in(local_app_data: Option<&OsStr>) -> Option<PathBuf> {
    let base = local_app_data.filter(|v| !v.is_empty())?;
    let alias = PathBuf::from(base)
        .join("Microsoft")
        .join("WindowsApps")
        .join("crosspaste-cli.exe");
    alias.is_file().then_some(alias)
}

#[cfg(windows)]
fn resolve_windows_msix_execution_alias() -> Option<PathBuf> {
    resolve_windows_msix_execution_alias_in(std::env::var_os("LOCALAPPDATA").as_deref())
}

/// When running inside a Linux AppImage, resolves the persistent outer `$APPIMAGE` path so
/// `~/.local/bin/crosspaste` or a native-messaging wrapper stays valid after unmount instead of
/// pointing into an ephemeral `/tmp` mount/extraction directory.
pub fn resolve_appimage_cli_binary(
    current_exe: Option<&Path>,
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
) -> Option<PathBuf> {
    let exe = current_exe?;
    let appimage_os = appimage.filter(|v| !v.is_empty())?;
    let appdir_os = appdir.filter(|v| !v.is_empty())?;

    let appimage_path = PathBuf::from(appimage_os);
    let appdir_path = PathBuf::from(appdir_os);
    if !appimage_path.is_absolute()
        || !appimage_path.is_file()
        || !appdir_path.is_absolute()
        || !appdir_path.is_dir()
    {
        return None;
    }

    let exe_cmp = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let dir_cmp = fs::canonicalize(&appdir_path).unwrap_or_else(|_| appdir_path.clone());
    if !exe_cmp.starts_with(&dir_cmp) {
        return None;
    }

    // Confirm this AppImage bundles the CLI helper before exposing the outer AppImage as CLI.
    let bundled_cli = [
        appdir_path.join("usr/bin/crosspaste"),
        appdir_path.join("usr/bin/crosspaste-cli"),
        appdir_path.join("bin/crosspaste"),
    ];
    if bundled_cli
        .iter()
        .any(|candidate| is_usable_cli_candidate(candidate, Some(exe)))
    {
        Some(appimage_path)
    } else {
        None
    }
}

/// Returns `true` when `a` and `b` refer to the exact same underlying file on disk.
///
/// On case-insensitive macOS APFS/HFS+ volumes, `Contents/MacOS/crosspaste` and
/// `Contents/MacOS/CrossPaste` compare unequal as path strings while sharing the same
/// `(dev, ino)` — comparing file identity prevents treating the GUI binary as the CLI.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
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

pub fn is_usable_cli_candidate(candidate: &Path, current_exe: Option<&Path>) -> bool {
    if !candidate.is_file() {
        return false;
    }
    if let Some(exe) = current_exe
        && is_same_file(candidate, exe)
    {
        return false;
    }
    true
}

pub fn resolve_cli_binary_from_exe(current_exe: Option<&Path>) -> Option<PathBuf> {
    // On Windows there is no renaming symlink: adding a folder to PATH exposes the file under its
    // own filename, so only `crosspaste-cli.exe` (matching WINDOWS_COMMAND_NAME) can resolve.
    let cli_names: &[&str] = if cfg!(windows) {
        &["crosspaste-cli.exe"]
    } else {
        &["crosspaste-cli", "crosspaste"]
    };

    resolve_cli_binary_from_exe_with_names(current_exe, cli_names)
}

pub fn resolve_cli_binary_from_exe_with_names(
    current_exe: Option<&Path>,
    cli_names: &[&str],
) -> Option<PathBuf> {
    if let Some(exe) = current_exe {
        if let Some(exe_dir) = exe.parent() {
            if let Some(parent_dir) = exe_dir.parent() {
                // Packaged macOS bundle: Contents/Resources/bin/crosspaste-cli (matches Kotlin layout)
                for name in cli_names {
                    let bundled = parent_dir.join("Resources").join("bin").join(name);
                    if is_usable_cli_candidate(&bundled, Some(exe)) {
                        return Some(bundled);
                    }
                }
                // Packaged Windows portable ZIP layout: <root>/bin/CrossPaste.exe alongside
                // <root>/app/bin/crosspaste-cli.exe (matches Kotlin CliSymlinkService PATH layout)
                if exe_dir
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
                {
                    for name in cli_names {
                        let portable_app_bin = parent_dir.join("app").join("bin").join(name);
                        if is_usable_cli_candidate(&portable_app_bin, Some(exe)) {
                            return Some(portable_app_bin);
                        }
                    }
                }
            }
            // Packaged Windows / Linux bundle: <exe_dir>/bin/crosspaste-cli(.exe)
            for name in cli_names {
                let bundled_bin = exe_dir.join("bin").join(name);
                if is_usable_cli_candidate(&bundled_bin, Some(exe)) {
                    return Some(bundled_bin);
                }
            }
            for name in cli_names {
                let sibling = exe_dir.join(name);
                if is_usable_cli_candidate(&sibling, Some(exe)) {
                    return Some(sibling);
                }
            }
        }

        // Dev build walk-up: look for Cargo `target/{debug,release}/crosspaste`
        let mut cursor = exe.parent();
        for _ in 0..8 {
            let Some(dir) = cursor else { break };
            for profile in ["debug", "release"] {
                for name in cli_names {
                    let candidate = dir.join("target").join(profile).join(name);
                    if is_usable_cli_candidate(&candidate, Some(exe)) {
                        return Some(candidate);
                    }
                }
            }
            cursor = dir.parent();
        }
    }

    // Fallback: current working directory `target/{debug,release}/crosspaste`
    if let Ok(cwd) = std::env::current_dir() {
        for profile in ["debug", "release"] {
            for name in cli_names {
                let candidate = cwd.join("target").join(profile).join(name);
                if is_usable_cli_candidate(&candidate, current_exe) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}
