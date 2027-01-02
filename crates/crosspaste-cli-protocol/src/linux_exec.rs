//! Persistent Linux executable resolution (AppImage-aware) shared between `crosspaste-app`
//! autostart registration and `crosspaste-cli` GUI auto-start discovery.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Resolved persistent Linux launch target plus AppImage runtime mode metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPersistentExecutable {
    pub path: PathBuf,
    pub is_appimage: bool,
    pub appimage_extract_and_run: bool,
}

/// Detects whether an AppImage process is running in extract-and-run mode (for environments
/// without FUSE such as Ubuntu without `libfuse2` or containers), either via
/// `APPIMAGE_EXTRACT_AND_RUN` or via the AppImage Type-2 runtime's `appimage_extracted_*` dir.
pub fn is_appimage_extract_and_run(appdir: &Path, extract_env: Option<&OsStr>) -> bool {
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

/// Resolves the persistent executable path and AppImage runtime flags for Linux autostart and
/// AppImage-aware launchers.
///
/// When running inside an AppImage (`APPIMAGE` and `APPDIR` are set by the AppImage runtime and
/// `current_exe` resides inside `APPDIR`), returns the validated outer `APPIMAGE` file path so the
/// entry does not point at an ephemeral `/tmp/.mount_*` or `/tmp/appimage_extracted_*` path.
pub fn resolve_linux_persistent_executable_info(
    current_exe: &Path,
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
    extract_env: Option<&OsStr>,
) -> LinuxPersistentExecutable {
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
                fs::canonicalize(current_exe).unwrap_or_else(|_| current_exe.to_path_buf());
            let dir_cmp = fs::canonicalize(&appdir_path).unwrap_or_else(|_| appdir_path.clone());
            if exe_cmp.starts_with(&dir_cmp) {
                let extract_and_run = is_appimage_extract_and_run(&appdir_path, extract_env);
                return LinuxPersistentExecutable {
                    path: appimage_path,
                    is_appimage: true,
                    appimage_extract_and_run: extract_and_run,
                };
            }
        }
    }
    LinuxPersistentExecutable {
        path: current_exe.to_path_buf(),
        is_appimage: false,
        appimage_extract_and_run: false,
    }
}

/// Convenience wrapper returning only the persistent executable path.
pub fn resolve_linux_persistent_executable(
    current_exe: &Path,
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
) -> PathBuf {
    resolve_linux_persistent_executable_info(current_exe, appimage, appdir, None).path
}
