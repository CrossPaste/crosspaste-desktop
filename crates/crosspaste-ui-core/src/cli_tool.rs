//! Cross-platform CLI command installation and shell availability probing.
//!
//! Mirrors Kotlin `com.crosspaste.cli.CliSymlinkService`:
//! - Resolves the bundled or dev-built `crosspaste` CLI executable.
//! - On macOS, manages the `/usr/local/bin/crosspaste` symlink with AppTranslocation and
//!   foreign-file conflict safety, attempting a direct symlink first and falling back to
//!   an `osascript` administrator-privilege prompt.
//! - Probes login shells (`/bin/zsh`, `/bin/bash`) with a bounded timeout and explicit
//!   output marker so user shell banners never confuse resolution.

use std::fs;
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

pub const DEFAULT_MACOS_LINK_PATH: &str = "/usr/local/bin/crosspaste";
pub const DEFAULT_LINUX_SYSTEM_PATHS: &[&str] =
    &["/usr/bin/crosspaste", "/usr/local/bin/crosspaste"];
pub const UNIX_COMMAND_NAME: &str = "crosspaste";
pub const WINDOWS_COMMAND_NAME: &str = "crosspaste-cli";
/// `cmd.exe` reads at most 8191 characters of an environment variable; refuse to grow the
/// combined machine + user PATH past this threshold (matches Kotlin `WindowsUserPathManager`).
pub const MAX_COMBINED_PATH_CHARS: usize = 8191;
const RESOLVED_MARKER: &str = "__CROSSPASTE_RESOLVED__";
#[cfg(any(unix, windows))]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(any(unix, windows))]
const MAX_PROBE_BYTES: usize = 64 * 1024;

/// Installation state matching Kotlin `CliSymlinkState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliSymlinkState {
    Probing,
    BinaryMissing,
    ExternallyManaged,
    Translocated,
    Installed,
    NotInstalled,
    NeedsRepair,
    Conflict,
}

/// Outcome of an install/repair request matching Kotlin `CliInstallResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliInstallResult {
    Success,
    Cancelled,
    Failure,
}

/// Whether the CLI command resolves in a given shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellAvailability {
    pub shell: String,
    pub resolved_path: Option<String>,
    pub available: bool,
}

/// Snapshot returned to native UI shells for the Command Line extension sub-page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliToolStatus {
    pub state: CliSymlinkState,
    pub command_name: String,
    pub binary_path: Option<String>,
    pub link_path: String,
    pub shells: Vec<ShellAvailability>,
}

/// Extracts the marker-tagged path from a shell probe's stdout, ignoring profile banners.
pub fn parse_resolved_command(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.strip_prefix(RESOLVED_MARKER)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

/// Maps an `osascript` exit code + stderr to [`CliInstallResult`].
/// AppleScript reports a cancelled admin prompt as error `(-128)`.
pub fn classify_osascript_result(exit_code: i32, stderr: &str) -> CliInstallResult {
    if exit_code == 0 {
        CliInstallResult::Success
    } else if stderr.contains("(-128)") {
        CliInstallResult::Cancelled
    } else {
        CliInstallResult::Failure
    }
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

/// When running inside a Linux AppImage, resolves the persistent outer `$APPIMAGE` path so
/// `~/.local/bin/crosspaste` symlinks to the outer AppImage (reusing `AppRun`'s `ARGV0=crosspaste`
/// dispatch) instead of an ephemeral `/tmp` mount/extraction path.
#[cfg(any(target_os = "linux", test))]
fn resolve_appimage_cli_binary(
    current_exe: Option<&Path>,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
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

fn is_usable_cli_candidate(candidate: &Path, current_exe: Option<&Path>) -> bool {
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

fn resolve_cli_binary_from_exe(current_exe: Option<&Path>) -> Option<PathBuf> {
    // On Windows there is no renaming symlink: adding a folder to PATH exposes the file under its
    // own filename, so only `crosspaste-cli.exe` (matching WINDOWS_COMMAND_NAME) can resolve.
    let cli_names: &[&str] = if cfg!(windows) {
        &["crosspaste-cli.exe"]
    } else {
        &["crosspaste-cli", "crosspaste"]
    };

    resolve_cli_binary_from_exe_with_names(current_exe, cli_names)
}

fn resolve_cli_binary_from_exe_with_names(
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

/// Computes the symlink state for `binary` and `link_path` on macOS.
pub fn compute_macos_symlink_state(binary: Option<&Path>, link_path: &Path) -> CliSymlinkState {
    let Some(binary) = binary.filter(|p| p.is_file()) else {
        return CliSymlinkState::BinaryMissing;
    };
    if binary.to_string_lossy().contains("/AppTranslocation/") {
        return CliSymlinkState::Translocated;
    }
    let meta = match fs::symlink_metadata(link_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CliSymlinkState::NotInstalled;
        }
        Err(_) => return CliSymlinkState::Conflict,
    };
    if !meta.file_type().is_symlink() {
        return CliSymlinkState::Conflict;
    }
    let Ok(target) = fs::read_link(link_path) else {
        return CliSymlinkState::NeedsRepair;
    };
    let resolved_target = if target.is_absolute() {
        target
    } else {
        link_path
            .parent()
            .map(|parent| parent.join(&target))
            .unwrap_or(target)
    };
    if normalize_lexical(&resolved_target) == normalize_lexical(binary) {
        CliSymlinkState::Installed
    } else {
        CliSymlinkState::NeedsRepair
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `where.exe` prints one bare path per match; the first non-empty line wins.
pub fn parse_where_path(output: &str) -> Option<String> {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

/// Whether `path` sits inside an installed MSIX package payload (`\WindowsApps\`).
pub fn is_msix_payload_path(path: &str) -> bool {
    let normalized = path.replace('/', "\\").to_ascii_lowercase();
    normalized.contains("\\windowsapps\\")
}

/// Canonical form for Windows PATH entry comparison: trimmed, unquoted, no trailing separator,
/// lowercased (matching Kotlin `WindowsUserPathManager.canonicalPathEntry`).
pub fn canonical_path_entry(entry: &str) -> String {
    let trimmed = entry.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    unquoted.trim_end_matches(['\\', '/']).to_lowercase()
}

/// Whether the semicolon-separated `path_value` contains `dir`, comparing both raw entries and
/// expanded entries (for `REG_EXPAND_SZ` `%VAR%` references).
pub fn path_value_contains_dir<F>(path_value: Option<&str>, dir: &str, expand: F) -> bool
where
    F: Fn(&str) -> String,
{
    let Some(path_value) = path_value else {
        return false;
    };
    let target = canonical_path_entry(dir);
    if target.is_empty() {
        return false;
    }
    path_value.split(';').any(|entry| {
        let canonical = canonical_path_entry(entry);
        !canonical.is_empty()
            && (canonical == target || canonical_path_entry(&expand(entry)) == target)
    })
}

/// Appends `dir` to a semicolon-separated Windows PATH string, tolerating a trailing separator.
pub fn append_to_path_value(path_value: Option<&str>, dir: &str) -> String {
    match path_value {
        None => dir.to_owned(),
        Some(v) if v.trim().is_empty() => dir.to_owned(),
        Some(v) if v.ends_with(';') => format!("{v}{dir}"),
        Some(v) => format!("{v};{dir}"),
    }
}

/// Moves `dir` to the front of `path_value`, dropping duplicate entries equal to `dir` (raw or
/// expanded) while preserving all other entries' text and order.
pub fn promote_in_path_value<F>(path_value: Option<&str>, dir: &str, expand: F) -> String
where
    F: Fn(&str) -> String,
{
    let target = canonical_path_entry(dir);
    let mut parts = Vec::new();
    parts.push(dir.to_owned());
    if let Some(raw) = path_value {
        for entry in raw.split(';') {
            let canonical = canonical_path_entry(entry);
            if !canonical.is_empty()
                && canonical != target
                && canonical_path_entry(&expand(entry)) != target
            {
                parts.push(entry.to_owned());
            }
        }
    }
    parts.join(";")
}

/// Pure Windows CLI state machine matching Kotlin `CliSymlinkService.computeWindowsState`.
pub fn compute_windows_cli_state<FOnPath, FResolves>(
    binary: Option<&Path>,
    is_on_path: FOnPath,
    resolves_to_binary: FResolves,
) -> CliSymlinkState
where
    FOnPath: FnOnce(&str) -> bool,
    FResolves: FnOnce(&Path) -> bool,
{
    let Some(binary) = binary.filter(|p| p.is_file()) else {
        return CliSymlinkState::BinaryMissing;
    };
    let binary_str = binary.to_string_lossy();
    if is_msix_payload_path(&binary_str) {
        return CliSymlinkState::ExternallyManaged;
    }
    let Some(bin_dir) = binary.parent().and_then(|p| p.to_str()) else {
        return CliSymlinkState::ExternallyManaged;
    };
    if !is_on_path(bin_dir) {
        return CliSymlinkState::NotInstalled;
    }
    if resolves_to_binary(binary) {
        CliSymlinkState::Installed
    } else {
        CliSymlinkState::NeedsRepair
    }
}

/// Pure Windows PATH install/repair coordinator matching Kotlin `CliSymlinkService.windowsPathInstall`.
pub fn install_windows_path<FOnPath, FAdd, FPromote, FResolves>(
    binary: Option<&Path>,
    mut is_on_path: FOnPath,
    mut add_to_user_path: FAdd,
    mut promote_to_front: FPromote,
    mut resolves_to_binary: FResolves,
) -> CliInstallResult
where
    FOnPath: FnMut(&str) -> bool,
    FAdd: FnMut(&str) -> bool,
    FPromote: FnMut(&str) -> bool,
    FResolves: FnMut(&Path) -> bool,
{
    let current = compute_windows_cli_state(binary, &mut is_on_path, &mut resolves_to_binary);
    if !matches!(
        current,
        CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
    ) {
        return CliInstallResult::Failure;
    }
    let Some(binary) = binary else {
        return CliInstallResult::Failure;
    };
    let Some(bin_dir) = binary.parent().and_then(|p| p.to_str()) else {
        return CliInstallResult::Failure;
    };
    if !add_to_user_path(bin_dir) {
        return CliInstallResult::Failure;
    }
    if !resolves_to_binary(binary) && !promote_to_front(bin_dir) {
        return CliInstallResult::Failure;
    }
    let final_state =
        compute_windows_cli_state(Some(binary), &mut is_on_path, &mut resolves_to_binary);
    if final_state == CliSymlinkState::Installed {
        CliInstallResult::Success
    } else {
        CliInstallResult::Failure
    }
}

/// Probes current CLI installation status and (optionally) login shell resolution.
pub fn inspect_cli_tool(probe_shells: bool) -> CliToolStatus {
    let binary = resolve_installable_cli_binary();
    let command_name = if cfg!(windows) {
        WINDOWS_COMMAND_NAME.to_owned()
    } else {
        UNIX_COMMAND_NAME.to_owned()
    };

    #[cfg(target_os = "macos")]
    let (state, link_path) = {
        let lp = PathBuf::from(DEFAULT_MACOS_LINK_PATH);
        let st = compute_macos_symlink_state(binary.as_deref(), &lp);
        (st, lp.to_string_lossy().into_owned())
    };

    #[cfg(windows)]
    let (state, link_path) = {
        let st = win_path::compute_state(binary.as_deref(), &command_name);
        let lp = binary
            .as_deref()
            .and_then(|p| p.parent())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        (st, lp)
    };

    #[cfg(not(any(target_os = "macos", windows)))]
    let (state, link_path) = {
        let user_link = default_linux_user_link_path();
        let (st, lp) =
            compute_linux_cli_state(binary.as_deref(), &user_link, DEFAULT_LINUX_SYSTEM_PATHS);
        (st, lp.to_string_lossy().into_owned())
    };

    let shells = if probe_shells {
        probe_shell_availability(&command_name)
    } else {
        Vec::new()
    };

    CliToolStatus {
        state,
        command_name,
        binary_path: binary.map(|p| p.to_string_lossy().into_owned()),
        link_path,
        shells,
    }
}

/// Installs or repairs the CLI terminal command:
/// - macOS: creates or repairs `/usr/local/bin/crosspaste` symlink
/// - Windows (non-MSIX): adds/promotes the CLI folder in `HKCU\Environment\Path`
/// - Linux (non-system-package): creates or repairs `$HOME/.local/bin/crosspaste` symlink
pub fn install_cli_tool() -> CliInstallResult {
    let binary = resolve_installable_cli_binary();
    #[cfg(target_os = "macos")]
    {
        let link_path = PathBuf::from(DEFAULT_MACOS_LINK_PATH);
        install_macos_symlink(binary.as_deref(), &link_path, osascript_install_symlink)
    }
    #[cfg(windows)]
    {
        win_path::install(binary.as_deref(), WINDOWS_COMMAND_NAME)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let user_link = default_linux_user_link_path();
        install_linux_user_symlink(binary.as_deref(), &user_link, DEFAULT_LINUX_SYSTEM_PATHS)
    }
}

/// Default per-user CLI symlink path on Linux (`$HOME/.local/bin/crosspaste`).
pub fn default_linux_user_link_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".local/bin")
            .join(UNIX_COMMAND_NAME);
    }
    PathBuf::from(DEFAULT_MACOS_LINK_PATH)
}

/// Computes the CLI installation state and effective link path on Linux.
///
/// - If the resolved CLI binary is already provided by a system package path (e.g., `/usr/bin/crosspaste`
///   from a `.deb`/`.rpm` install, or a system symlink already pointing to `binary`), returns
///   `ExternallyManaged` so the UI never asks to shadow it.
/// - Otherwise evaluates the per-user symlink at `user_link_path` (typically `~/.local/bin/crosspaste`)
///   using the same symlink state machine as macOS (`Installed`, `NotInstalled`, `NeedsRepair`,
///   `Conflict`).
pub fn compute_linux_cli_state(
    binary: Option<&Path>,
    user_link_path: &Path,
    system_paths: &[&str],
) -> (CliSymlinkState, PathBuf) {
    let Some(binary) = binary.filter(|p| p.is_file()) else {
        return (CliSymlinkState::BinaryMissing, user_link_path.to_path_buf());
    };
    for sys in system_paths {
        let sys_path = Path::new(sys);
        if sys_path.exists() && is_same_file(sys_path, binary) {
            return (CliSymlinkState::ExternallyManaged, sys_path.to_path_buf());
        }
    }
    let state = compute_macos_symlink_state(Some(binary), user_link_path);
    (state, user_link_path.to_path_buf())
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn install_linux_user_symlink(
    binary: Option<&Path>,
    user_link_path: &Path,
    system_paths: &[&str],
) -> CliInstallResult {
    let (current, _) = compute_linux_cli_state(binary, user_link_path, system_paths);
    if !matches!(
        current,
        CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
    ) {
        return CliInstallResult::Failure;
    }
    let Some(binary) = binary else {
        return CliInstallResult::Failure;
    };
    match attempt_direct_symlink_install(binary, user_link_path) {
        Some(CliInstallResult::Success) => {
            if compute_macos_symlink_state(Some(binary), user_link_path)
                == CliSymlinkState::Installed
            {
                CliInstallResult::Success
            } else {
                CliInstallResult::Failure
            }
        }
        _ => CliInstallResult::Failure,
    }
}

#[cfg(any(target_os = "macos", all(unix, test)))]
fn install_macos_symlink<F>(
    binary: Option<&Path>,
    link_path: &Path,
    escalated_install: F,
) -> CliInstallResult
where
    F: FnOnce(&Path, &Path) -> CliInstallResult,
{
    let current = compute_macos_symlink_state(binary, link_path);
    if !matches!(
        current,
        CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
    ) {
        return CliInstallResult::Failure;
    }
    let Some(binary) = binary else {
        return CliInstallResult::Failure;
    };

    let result = match attempt_direct_symlink_install(binary, link_path) {
        Some(direct) => direct,
        None => escalated_install(binary, link_path),
    };

    if result != CliInstallResult::Success {
        return result;
    }
    if compute_macos_symlink_state(Some(binary), link_path) == CliSymlinkState::Installed {
        CliInstallResult::Success
    } else {
        CliInstallResult::Failure
    }
}

/// Attempts direct symlink creation without privilege escalation.
/// Returns `Some(Failure)` on foreign-file conflict (must never escalate to delete it),
/// `Some(Success)` when created directly, or `None` when escalation should be attempted.
#[cfg(any(target_os = "macos", target_os = "linux", all(unix, test)))]
fn attempt_direct_symlink_install(binary: &Path, link_path: &Path) -> Option<CliInstallResult> {
    if let Ok(meta) = fs::symlink_metadata(link_path) {
        if !meta.file_type().is_symlink() {
            tracing::warn!(
                path = %link_path.display(),
                "A foreign file appeared at CLI link path; refusing to replace it"
            );
            return Some(CliInstallResult::Failure);
        }
        if let Err(err) = fs::remove_file(link_path) {
            tracing::info!(%err, "Direct symlink removal failed; escalating to admin prompt");
            return None;
        }
    } else if let Some(parent) = link_path.parent()
        && !parent.exists()
        && let Err(err) = fs::create_dir_all(parent)
    {
        tracing::info!(%err, "Direct link parent dir creation failed; escalating to admin prompt");
        return None;
    }

    #[cfg(unix)]
    {
        match std::os::unix::fs::symlink(binary, link_path) {
            Ok(()) => Some(CliInstallResult::Success),
            Err(err) => {
                tracing::info!(%err, "Direct symlink install failed; escalating to admin prompt");
                None
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (binary, link_path);
        Some(CliInstallResult::Failure)
    }
}

/// Escalated macOS symlink creation via `osascript` matching Kotlin `CliSymlinkService.osascriptInstall`.
#[cfg(target_os = "macos")]
fn osascript_install_symlink(cli_binary: &Path, link: &Path) -> CliInstallResult {
    let dir = link.parent().unwrap_or(link);
    let script = concat!(
        "on run argv\n",
        "set cliPath to quoted form of item 1 of argv\n",
        "set dirPath to quoted form of item 2 of argv\n",
        "set linkPath to quoted form of item 3 of argv\n",
        "set shellCmd to \"mkdir -p \" & dirPath & \"; \" & ",
        "\"if [ -L \" & linkPath & \" ]; then rm -f \" & linkPath & \"; fi; \" & ",
        "\"if [ -e \" & linkPath & \" ] || [ -L \" & linkPath & \" ]; then exit 40; fi; \" & ",
        "\"ln -s \" & cliPath & \" \" & linkPath\n",
        "do shell script shellCmd with administrator privileges\n",
        "end run",
    );

    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(cli_binary.as_os_str())
        .arg(dir.as_os_str())
        .arg(link.as_os_str())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();

    match output {
        Ok(out) => {
            let code = out.status.code().unwrap_or(-1);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let result = classify_osascript_result(code, &stderr);
            if result == CliInstallResult::Failure {
                tracing::warn!(exit_code = code, stderr = %stderr, "osascript CLI install failed");
            }
            result
        }
        Err(err) => {
            tracing::warn!(%err, "Failed to run osascript for CLI symlink install");
            CliInstallResult::Failure
        }
    }
}

/// Probes login shells to see whether `command_name` resolves on PATH.
pub fn probe_shell_availability(command_name: &str) -> Vec<ShellAvailability> {
    #[cfg(unix)]
    {
        let mut shells: Vec<&str> = ["/bin/zsh", "/bin/bash"]
            .into_iter()
            .filter(|path| Path::new(path).is_file())
            .collect();
        if shells.is_empty() {
            shells.push("/bin/sh");
        }
        let probe_cmd =
            format!("p=$(command -v {command_name}) && printf '\\n{RESOLVED_MARKER}%s\\n' \"$p\"");
        shells
            .into_iter()
            .map(|shell_path| {
                let name = Path::new(shell_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| shell_path.to_owned());
                let resolved_path = run_shell_probe(shell_path, &probe_cmd, PROBE_TIMEOUT);
                let available = resolved_path.is_some();
                ShellAvailability {
                    shell: name,
                    resolved_path,
                    available,
                }
            })
            .collect()
    }
    #[cfg(windows)]
    {
        win_path::probe_shell_availability(command_name)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = command_name;
        Vec::new()
    }
}

#[cfg(windows)]
mod win_path {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use crosspaste_platform::windows_env::{
        broadcast_environment_change, expand_env, read_expanded_machine_path,
        read_expanded_user_path, read_raw_user_path, write_user_path,
    };

    use super::{
        CliInstallResult, CliSymlinkState, MAX_COMBINED_PATH_CHARS, MAX_PROBE_BYTES, PROBE_TIMEOUT,
        RESOLVED_MARKER, ShellAvailability, append_to_path_value, canonical_path_entry,
        compute_windows_cli_state, install_windows_path, parse_resolved_command, parse_where_path,
        path_value_contains_dir, promote_in_path_value,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn new_process_path() -> Option<String> {
        let mut parts = Vec::new();
        if let Some(machine) = read_expanded_machine_path()
            && !machine.is_empty()
        {
            parts.push(machine);
        }
        if let Some(user) = read_expanded_user_path()
            && !user.is_empty()
        {
            parts.push(user);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(";"))
        }
    }

    fn is_on_path(dir: &str) -> bool {
        let user_raw = match read_raw_user_path() {
            Ok((raw, _)) => raw,
            Err(err) => {
                tracing::warn!(%err, "Failed to read HKCU Environment Path");
                None
            }
        };
        if path_value_contains_dir(user_raw.as_deref(), dir, expand_env) {
            return true;
        }
        let machine = read_expanded_machine_path();
        path_value_contains_dir(machine.as_deref(), dir, expand_env)
    }

    fn edit_user_path<F>(dir: &str, transform: F) -> bool
    where
        F: FnOnce(Option<&str>) -> String,
    {
        let (raw, expandable) = match read_raw_user_path() {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(%err, "Failed to read HKCU Environment Path");
                return false;
            }
        };
        let updated = transform(raw.as_deref());
        if raw.as_deref() != Some(updated.as_str()) {
            let machine = read_expanded_machine_path();
            let combined_len =
                append_to_path_value(machine.as_deref(), &expand_env(&updated)).len();
            if combined_len > MAX_COMBINED_PATH_CHARS {
                tracing::warn!(
                    combined_len,
                    limit = MAX_COMBINED_PATH_CHARS,
                    dir,
                    "Refusing to grow PATH beyond Windows cmd.exe limit"
                );
                return false;
            }
            if let Err(err) = write_user_path(&updated, expandable) {
                tracing::warn!(%err, dir, "Failed to write HKCU Environment Path");
                return false;
            }
        }
        broadcast_environment_change();
        true
    }

    fn add_to_user_path(dir: &str) -> bool {
        edit_user_path(dir, |raw| {
            if path_value_contains_dir(raw, dir, expand_env) {
                raw.unwrap_or_default().to_owned()
            } else {
                append_to_path_value(raw, dir)
            }
        })
    }

    fn promote_to_user_path_front(dir: &str) -> bool {
        edit_user_path(dir, |raw| promote_in_path_value(raw, dir, expand_env))
    }

    fn run_probe_process<P>(
        program: &str,
        args: &[&str],
        env_path: Option<&str>,
        parse: P,
        timeout: Duration,
    ) -> Option<String>
    where
        P: Fn(&str) -> Option<String> + Send + 'static,
    {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(path) = env_path {
            cmd.env("Path", path);
        }
        let mut child = cmd.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while buf.len() < MAX_PROBE_BYTES {
                match stdout.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let keep = (MAX_PROBE_BYTES - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..keep]);
                        let text = String::from_utf8_lossy(&buf);
                        if text.contains('\n')
                            && let Some(found) = parse(&text)
                        {
                            let _ = tx.send(Some(found));
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&buf);
            let _ = tx.send(parse(&text));
        });

        let deadline = Instant::now() + timeout;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let answer = rx.recv_timeout(remaining).ok().flatten();
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
        answer
    }

    fn resolves_to_binary(command_name: &str, binary: &Path) -> bool {
        let env_path = new_process_path();
        let Some(resolved) = run_probe_process(
            "where.exe",
            &[command_name],
            env_path.as_deref(),
            parse_where_path,
            PROBE_TIMEOUT,
        ) else {
            return false;
        };
        canonical_path_entry(&resolved) == canonical_path_entry(&binary.to_string_lossy())
    }

    pub(super) fn compute_state(binary: Option<&Path>, command_name: &str) -> CliSymlinkState {
        compute_windows_cli_state(binary, is_on_path, |b| resolves_to_binary(command_name, b))
    }

    pub(super) fn install(binary: Option<&Path>, command_name: &str) -> CliInstallResult {
        install_windows_path(
            binary,
            is_on_path,
            add_to_user_path,
            promote_to_user_path_front,
            |b| resolves_to_binary(command_name, b),
        )
    }

    pub(super) fn probe_shell_availability(command_name: &str) -> Vec<ShellAvailability> {
        let registry_path = new_process_path();
        let cmd_resolved = run_probe_process(
            "where.exe",
            &[command_name],
            registry_path.as_deref(),
            parse_where_path,
            PROBE_TIMEOUT,
        );
        let ps_script = format!(
            "$p=(Get-Command {command_name} -ErrorAction SilentlyContinue).Source; if($p){{Write-Output ('{RESOLVED_MARKER}' + $p)}}"
        );
        let ps_resolved = run_probe_process(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", &ps_script],
            registry_path.as_deref(),
            parse_resolved_command,
            PROBE_TIMEOUT,
        );
        vec![
            ShellAvailability {
                shell: "cmd".to_owned(),
                available: cmd_resolved.is_some(),
                resolved_path: cmd_resolved,
            },
            ShellAvailability {
                shell: "powershell".to_owned(),
                available: ps_resolved.is_some(),
                resolved_path: ps_resolved,
            },
        ]
    }
}

#[cfg(unix)]
fn run_shell_probe(shell_path: &str, probe_cmd: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new(shell_path)
        .args(["-lc", probe_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while buf.len() < MAX_PROBE_BYTES {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let keep = (MAX_PROBE_BYTES - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..keep]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(found) = parse_resolved_command(&text) {
                        let _ = tx.send(Some(found));
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&buf);
        let _ = tx.send(parse_resolved_command(&text));
    });

    let deadline = Instant::now() + timeout;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let answer = rx.recv_timeout(remaining).ok().flatten();
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_resolved_command_ignores_shell_banners() {
        let output = "Welcome to zsh!\n__CROSSPASTE_RESOLVED__/usr/local/bin/crosspaste\nbye\n";
        assert_eq!(
            parse_resolved_command(output).as_deref(),
            Some("/usr/local/bin/crosspaste")
        );
        assert_eq!(parse_resolved_command("no marker here"), None);
    }

    #[test]
    fn classify_osascript_maps_success_cancel_and_failure() {
        assert_eq!(classify_osascript_result(0, ""), CliInstallResult::Success);
        assert_eq!(
            classify_osascript_result(1, "execution error: User canceled. (-128)"),
            CliInstallResult::Cancelled
        );
        assert_eq!(
            classify_osascript_result(40, "conflict"),
            CliInstallResult::Failure
        );
    }

    #[cfg(unix)]
    #[test]
    fn macos_symlink_state_machine_and_direct_install_work() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("crosspaste");
        let other = dir.path().join("other-cli");
        let link = dir.path().join("bin").join("crosspaste");
        fs::write(&binary, b"#!/bin/sh\n").unwrap();
        fs::write(&other, b"#!/bin/sh\n").unwrap();

        assert_eq!(
            compute_macos_symlink_state(None, &link),
            CliSymlinkState::BinaryMissing
        );
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::NotInstalled
        );

        let installed = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("should not escalate when directory is writable")
        });
        assert_eq!(installed, CliInstallResult::Success);
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Installed
        );

        // Point symlink elsewhere -> NeedsRepair, then repair succeeds.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::NeedsRepair
        );
        let repaired = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("should not escalate on writable repair")
        });
        assert_eq!(repaired, CliInstallResult::Success);
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Installed
        );

        // Replace symlink with a regular file -> Conflict, must refuse without deleting.
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"foreign").unwrap();
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Conflict
        );
        let refused = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("must never escalate on foreign file conflict")
        });
        assert_eq!(refused, CliInstallResult::Failure);
        assert_eq!(fs::read(&link).unwrap(), b"foreign");
    }

    #[cfg(unix)]
    #[test]
    fn translocated_binary_path_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let trans_dir = dir.path().join("AppTranslocation").join("UUID").join("d");
        fs::create_dir_all(&trans_dir).unwrap();
        let bin = trans_dir.join("crosspaste");
        fs::write(&bin, b"bin").unwrap();
        let link = dir.path().join("link");
        assert_eq!(
            compute_macos_symlink_state(Some(&bin), &link),
            CliSymlinkState::Translocated
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_cli_binary_excludes_same_inode_gui_and_prefers_bundled_cli() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("CrossPaste.app").join("Contents");
        let macos_dir = contents.join("MacOS");
        let res_bin_dir = contents.join("Resources").join("bin");
        fs::create_dir_all(&macos_dir).unwrap();

        let gui_exe = macos_dir.join("CrossPaste");
        fs::write(&gui_exe, b"gui-binary").unwrap();
        // On case-insensitive volumes `crosspaste` already points to `CrossPaste`; on
        // case-sensitive volumes a hardlink reproduces the identical-inode hazard.
        let lower_sibling = macos_dir.join("crosspaste");
        if !lower_sibling.exists() {
            fs::hard_link(&gui_exe, &lower_sibling).unwrap();
        }
        assert!(is_same_file(&gui_exe, &lower_sibling));
        assert!(!is_usable_cli_candidate(&lower_sibling, Some(&gui_exe)));

        // Once the bundled CLI exists at Contents/Resources/bin/crosspaste-cli, it is chosen.
        fs::create_dir_all(&res_bin_dir).unwrap();
        let bundled_cli = res_bin_dir.join("crosspaste-cli");
        fs::write(&bundled_cli, b"cli-binary").unwrap();
        assert_eq!(
            resolve_cli_binary_from_exe(Some(&gui_exe)).as_deref(),
            Some(bundled_cli.as_path())
        );
    }

    #[test]
    fn windows_path_helpers_match_kotlin_semantics() {
        assert!(is_msix_payload_path(
            r"C:\Program Files\WindowsApps\CrossPaste_1.0\app\bin\crosspaste-cli.exe"
        ));
        assert!(is_msix_payload_path(
            "C:/Program Files/WindowsApps/CrossPaste/crosspaste-cli.exe"
        ));
        assert!(!is_msix_payload_path(
            r"C:\Users\alice\CrossPaste\bin\crosspaste-cli.exe"
        ));

        assert_eq!(
            canonical_path_entry(r#" "C:\Tools\CrossPaste\" "#),
            r"c:\tools\crosspaste"
        );

        let expand = |s: &str| s.replace("%USERPROFILE%", r"C:\Users\alice");
        assert!(path_value_contains_dir(
            Some(r"C:\Windows;%USERPROFILE%\CrossPaste\bin;C:\Other"),
            r"c:\users\alice\crosspaste\bin\",
            expand
        ));
        assert!(!path_value_contains_dir(
            Some(r"C:\Windows;C:\Other"),
            r"C:\Users\alice\CrossPaste\bin",
            expand
        ));

        assert_eq!(append_to_path_value(None, r"C:\App\bin"), r"C:\App\bin");
        assert_eq!(
            append_to_path_value(Some(r"C:\Windows;"), r"C:\App\bin"),
            r"C:\Windows;C:\App\bin"
        );
        assert_eq!(
            append_to_path_value(Some(r"C:\Windows"), r"C:\App\bin"),
            r"C:\Windows;C:\App\bin"
        );

        assert_eq!(
            promote_in_path_value(
                Some(r"C:\First;%USERPROFILE%\CrossPaste\bin;C:\Last"),
                r"C:\Users\alice\CrossPaste\bin",
                expand
            ),
            r"C:\Users\alice\CrossPaste\bin;C:\First;C:\Last"
        );

        assert_eq!(
            parse_where_path(
                "\r\n  C:\\App\\bin\\crosspaste-cli.exe  \r\nC:\\Other\\crosspaste-cli.exe\r\n"
            )
            .as_deref(),
            Some(r"C:\App\bin\crosspaste-cli.exe")
        );
        assert_eq!(parse_where_path("   \n\t\n"), None);
    }

    #[test]
    fn windows_cli_state_machine_and_install_repair_work() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let binary = bin_dir.join("crosspaste-cli.exe");
        fs::write(&binary, b"fake-exe").unwrap();

        assert_eq!(
            compute_windows_cli_state(None, |_| true, |_| true),
            CliSymlinkState::BinaryMissing
        );
        assert_eq!(
            compute_windows_cli_state(Some(&binary), |_| false, |_| false),
            CliSymlinkState::NotInstalled
        );
        assert_eq!(
            compute_windows_cli_state(Some(&binary), |_| true, |_| false),
            CliSymlinkState::NeedsRepair
        );
        assert_eq!(
            compute_windows_cli_state(Some(&binary), |_| true, |_| true),
            CliSymlinkState::Installed
        );

        // Install from NotInstalled with shadow -> add + promote -> Installed.
        let on_path = std::cell::Cell::new(false);
        let promoted = std::cell::Cell::new(false);
        let res = install_windows_path(
            Some(&binary),
            |_| on_path.get(),
            |_| {
                on_path.set(true);
                true
            },
            |_| {
                promoted.set(true);
                true
            },
            |_| promoted.get(),
        );
        assert_eq!(res, CliInstallResult::Success);
        assert!(on_path.get());
        assert!(promoted.get());

        // Machine-PATH shadow survives promotion -> Failure (never claims false success).
        let res_shadowed =
            install_windows_path(Some(&binary), |_| true, |_| true, |_| true, |_| false);
        assert_eq!(res_shadowed, CliInstallResult::Failure);
    }

    #[cfg(unix)]
    #[test]
    fn linux_cli_state_and_user_symlink_install_work() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let binary = bin_dir.join("crosspaste");
        fs::write(&binary, b"fake-cli").unwrap();

        let user_link = dir.path().join("home/.local/bin/crosspaste");

        // Missing binary -> BinaryMissing
        let (st, lp) = compute_linux_cli_state(None, &user_link, &[]);
        assert_eq!(st, CliSymlinkState::BinaryMissing);
        assert_eq!(lp, user_link);

        // System-managed path matches binary -> ExternallyManaged
        let bin_str = binary.to_string_lossy().into_owned();
        let (st, lp) = compute_linux_cli_state(Some(&binary), &user_link, &[bin_str.as_str()]);
        assert_eq!(st, CliSymlinkState::ExternallyManaged);
        assert_eq!(lp, binary);

        // Not installed -> installs into ~/.local/bin/crosspaste
        let (st, _) = compute_linux_cli_state(Some(&binary), &user_link, &[]);
        assert_eq!(st, CliSymlinkState::NotInstalled);
        assert_eq!(
            install_linux_user_symlink(Some(&binary), &user_link, &[]),
            CliInstallResult::Success
        );
        let (st, _) = compute_linux_cli_state(Some(&binary), &user_link, &[]);
        assert_eq!(st, CliSymlinkState::Installed);

        // Foreign regular file -> Conflict and refuses to overwrite
        fs::remove_file(&user_link).unwrap();
        fs::write(&user_link, b"foreign-script").unwrap();
        let (st, _) = compute_linux_cli_state(Some(&binary), &user_link, &[]);
        assert_eq!(st, CliSymlinkState::Conflict);
        assert_eq!(
            install_linux_user_symlink(Some(&binary), &user_link, &[]),
            CliInstallResult::Failure
        );
        assert_eq!(fs::read(&user_link).unwrap(), b"foreign-script");
    }

    #[test]
    fn appimage_cli_resolution_targets_outer_appimage_when_validated() {
        let dir = tempfile::tempdir().unwrap();
        let appdir = dir.path().join("CrossPaste.AppDir");
        let usr_bin = appdir.join("usr/bin");
        fs::create_dir_all(&usr_bin).unwrap();
        let gui = usr_bin.join("crosspaste-linux");
        let cli = usr_bin.join("crosspaste");
        fs::write(&gui, b"gui").unwrap();
        fs::write(&cli, b"cli").unwrap();

        let outer = dir.path().join("CrossPaste-3.0.0.AppImage");
        fs::write(&outer, b"appimage").unwrap();

        // Installable symlink target resolves to outer AppImage...
        assert_eq!(
            resolve_appimage_cli_binary(
                Some(&gui),
                Some(outer.as_os_str()),
                Some(appdir.as_os_str()),
            ),
            Some(outer.clone())
        );
        // ...while direct CLI resolution for plugins keeps the inner CLI executable.
        if !cfg!(windows) {
            assert_eq!(resolve_cli_binary_from_exe(Some(&gui)), Some(cli.clone()));
        }

        // Non-AppImage binary must ignore stale APPIMAGE/APPDIR env vars
        let outside = dir.path().join("outside/crosspaste-linux");
        fs::create_dir_all(outside.parent().unwrap()).unwrap();
        fs::write(&outside, b"outside").unwrap();
        assert_eq!(
            resolve_appimage_cli_binary(
                Some(&outside),
                Some(outer.as_os_str()),
                Some(appdir.as_os_str()),
            ),
            None
        );

        // AppImage without bundled CLI binary returns None
        fs::remove_file(&cli).unwrap();
        assert_eq!(
            resolve_appimage_cli_binary(
                Some(&gui),
                Some(outer.as_os_str()),
                Some(appdir.as_os_str()),
            ),
            None
        );
    }

    #[test]
    fn resolve_cli_binary_supports_windows_portable_app_bin_layout() {
        let dir = tempfile::tempdir().unwrap();
        let gui_dir = dir.path().join("bin");
        let app_bin_dir = dir.path().join("app").join("bin");
        fs::create_dir_all(&gui_dir).unwrap();
        fs::create_dir_all(&app_bin_dir).unwrap();

        let gui_exe = gui_dir.join("CrossPaste.exe");
        let cli_exe = app_bin_dir.join("crosspaste-cli.exe");
        fs::write(&gui_exe, b"gui").unwrap();
        fs::write(&cli_exe, b"cli").unwrap();

        assert_eq!(
            resolve_cli_binary_from_exe_with_names(Some(&gui_exe), &["crosspaste-cli.exe"]),
            Some(cli_exe.clone())
        );

        // Non-`bin` install directories must not accidentally resolve a sibling `../app/bin/`.
        let installed_dir = dir.path().join("CrossPaste");
        let installed_bin = installed_dir.join("bin");
        fs::create_dir_all(&installed_bin).unwrap();
        let installed_gui = installed_dir.join("CrossPaste.exe");
        let installed_cli = installed_bin.join("crosspaste-cli.exe");
        fs::write(&installed_gui, b"gui").unwrap();
        fs::write(&installed_cli, b"cli").unwrap();

        assert_eq!(
            resolve_cli_binary_from_exe_with_names(Some(&installed_gui), &["crosspaste-cli.exe"]),
            Some(installed_cli)
        );
    }
}
