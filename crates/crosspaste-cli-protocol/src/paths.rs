//! Shared user-data directory resolution helpers used by both `crosspaste-app` and `crosspaste-cli`.

use std::io;
use std::path::{Path, PathBuf};

/// Environment variable overriding the user data directory (matches Kotlin
/// `NativePlatformPathProvider.USER_DATA_DIR_ENV`).
pub const USER_DATA_DIR_ENV: &str = "CROSSPASTE_USER_DATA_DIR";

/// Returns the non-blank value of [`USER_DATA_DIR_ENV`], if set.
pub fn user_data_dir_override() -> Option<PathBuf> {
    std::env::var_os(USER_DATA_DIR_ENV)
        .map(PathBuf::from)
        .filter(|path| !path.to_string_lossy().trim().is_empty())
}

/// Like Kotlin's `user.home`: `HOME` / `USERPROFILE`, else the account's profile
/// directory (passwd entry on Unix, `GetUserProfileDirectory` on Windows).
pub fn home_dir() -> io::Result<PathBuf> {
    non_empty_home(std::env::home_dir())
}

/// Guard: current std already skips an empty `HOME` and uses the passwd entry, but an
/// empty value must never make every path relative to the working directory.
pub fn non_empty_home(home: Option<PathBuf>) -> io::Result<PathBuf> {
    home.filter(|home| !home.as_os_str().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))
}

/// Default per-platform installed user-data directory under `home`.
pub fn platform_user_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/CrossPaste")
    } else if cfg!(windows) {
        home.join(".crosspaste")
    } else {
        home.join(".local/share/.crosspaste")
    }
}

/// The installed application's default user-data directory on the current platform, ignoring
/// debug-build `.dev-data` redirection and [`USER_DATA_DIR_ENV`].
pub fn installed_default_user_dir() -> io::Result<PathBuf> {
    Ok(platform_user_dir(&home_dir()?))
}
