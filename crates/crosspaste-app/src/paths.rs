//! Port of the desktop path providers (`DesktopAppPathProvider`,
//! `DesktopUserDataPathProvider`, `UserDataPathProvider`).

#[cfg(any(target_os = "linux", test))]
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::AppConfig;

/// Environment variable overriding the user data directory (matches Kotlin
/// `NativePlatformPathProvider.USER_DATA_DIR_ENV`).
pub const USER_DATA_DIR_ENV: &str = "CROSSPASTE_USER_DATA_DIR";

/// Returns the non-blank value of [`USER_DATA_DIR_ENV`], if set.
pub fn user_data_dir_override() -> Option<PathBuf> {
    std::env::var_os(USER_DATA_DIR_ENV)
        .map(PathBuf::from)
        .filter(|path| !path.to_string_lossy().trim().is_empty())
}

/// The user directory: config, identity, logs, keys.
///
/// If [`USER_DATA_DIR_ENV`] is set, it overrides the default location (useful for isolated dev and
/// test instances). Otherwise debug builds always use `<repo>/.dev-data`, a copy of real Kotlin
/// data, so development never touches the installed app's data.
pub fn user_dir() -> io::Result<PathBuf> {
    if let Some(override_dir) = user_data_dir_override() {
        return Ok(override_dir);
    }
    if cfg!(debug_assertions) {
        return Ok(dev_data_dir());
    }
    Ok(platform_user_dir(&home_dir()?))
}

/// The installed application's default user-data directory on the current platform, ignoring
/// debug-build `.dev-data` redirection and [`USER_DATA_DIR_ENV`].
///
/// Used by development builds to advertise their `cli-endpoint.dev.json` pointer so a
/// PATH-installed `crosspaste` CLI can discover a running dev instance (matches Kotlin
/// `installedAppDefaultUserDataDir`).
pub fn installed_default_user_dir() -> io::Result<PathBuf> {
    Ok(platform_user_dir(&home_dir()?))
}

/// Like Kotlin's `user.home`: `HOME` / `USERPROFILE`, else the account's profile
/// directory (passwd entry on Unix, `GetUserProfileDirectory` on Windows).
pub fn home_dir() -> io::Result<PathBuf> {
    non_empty_home(std::env::home_dir())
}

/// Guard: current std already skips an empty `HOME` and uses the passwd entry, but an
/// empty value must never make every path relative to the working directory.
fn non_empty_home(home: Option<PathBuf>) -> io::Result<PathBuf> {
    home.filter(|home| !home.as_os_str().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))
}

/// Kotlin Desktop's Downloads default, including its Linux XDG override.
pub fn downloads_dir() -> io::Result<PathBuf> {
    let home = home_dir()?;
    #[cfg(target_os = "linux")]
    if let Some(dir) =
        resolve_xdg_download_dir(&home, std::env::var_os("XDG_CONFIG_HOME").as_deref())
    {
        return Ok(dir);
    }
    Ok(home.join("Downloads"))
}

#[cfg(any(target_os = "linux", test))]
fn resolve_xdg_download_dir(home: &Path, xdg_config_home: Option<&OsStr>) -> Option<PathBuf> {
    let config_root = xdg_config_home
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".config"));
    let config = std::fs::read_to_string(config_root.join("user-dirs.dirs")).ok()?;
    parse_xdg_download_dir(&config, home)
}

#[cfg(any(target_os = "linux", test))]
fn parse_xdg_download_dir(config: &str, home: &Path) -> Option<PathBuf> {
    let raw = config
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.strip_prefix("XDG_DOWNLOAD_DIR="))?;
    let value = raw
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(raw);
    if value == "$HOME" || value == "${HOME}" {
        return Some(home.to_path_buf());
    }
    if let Some(rel) = value
        .strip_prefix("$HOME/")
        .or_else(|| value.strip_prefix("${HOME}/"))
    {
        let rel = rel.trim_start_matches('/');
        return Some(if rel.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rel)
        });
    }
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// Kotlin `AppInfo.userName`: the last component of `user.home`. Names the keychain account.
pub fn home_dir_name() -> io::Result<String> {
    let home = home_dir()?;
    home.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory has no name"))
}

/// Default development data directory (`<repo>/.dev-data`).
pub fn default_dev_data_dir() -> PathBuf {
    dev_data_dir()
}

fn dev_data_dir() -> PathBuf {
    // crates/crosspaste-app -> repository root
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .ancestors()
        .nth(2)
        .unwrap_or(manifest_dir)
        .join(".dev-data")
}

fn platform_user_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/CrossPaste")
    } else if cfg!(windows) {
        home.join(".crosspaste")
    } else {
        home.join(".local/share/.crosspaste")
    }
}

/// Root of stored paste data (`data`, `images`, `files`, ...).
///
/// Debug builds ignore a custom `storagePath`: running `cargo run` against a directory that has
/// a production config must never silently target the installed app's live data. Release builds
/// always honor `storagePath` (including under `CROSSPASTE_USER_DATA_DIR`, where storage
/// migration remains enabled).
pub fn storage_root(user_dir: &Path, config: &AppConfig) -> PathBuf {
    if cfg!(debug_assertions) {
        if !config.use_default_storage_path {
            tracing::warn!(
                "debug build: ignoring the configured storage path {} and using {}",
                config.storage_path,
                user_dir.display()
            );
        }
        return user_dir.to_path_buf();
    }
    configured_storage_root(user_dir, config)
}

/// The default storage path is the user directory on every desktop platform.
fn configured_storage_root(user_dir: &Path, config: &AppConfig) -> PathBuf {
    if config.use_default_storage_path {
        user_dir.to_path_buf()
    } else {
        PathBuf::from(&config.storage_path)
    }
}

/// Directory holding `crosspaste.db` (Kotlin `AppFileType.DATA`).
pub fn data_dir(storage_root: &Path) -> PathBuf {
    storage_root.join("data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_data_dir_is_at_the_repository_root() {
        let dir = dev_data_dir();
        assert!(dir.ends_with(".dev-data"));
        assert!(dir.parent().unwrap().join("Cargo.toml").exists());
        assert!(dir.parent().unwrap().join("crates").is_dir());
    }

    #[test]
    fn empty_or_missing_home_is_rejected() {
        assert!(non_empty_home(None).is_err());
        assert!(non_empty_home(Some(PathBuf::new())).is_err());
        assert_eq!(
            non_empty_home(Some(PathBuf::from("/home/u"))).unwrap(),
            Path::new("/home/u")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new("/Users/u")),
            Path::new("/Users/u/Library/Application Support/CrossPaste")
        );
    }

    #[cfg(windows)]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new(r"C:\Users\u")),
            Path::new(r"C:\Users\u\.crosspaste")
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn platform_user_dir_matches_kotlin() {
        assert_eq!(
            platform_user_dir(Path::new("/home/u")),
            Path::new("/home/u/.local/share/.crosspaste")
        );
    }

    #[test]
    fn configured_storage_root_follows_config() {
        let user = Path::new("/u");
        assert_eq!(configured_storage_root(user, &AppConfig::default()), user);
        let custom = AppConfig {
            use_default_storage_path: false,
            storage_path: "/mnt/cp".to_string(),
            ..AppConfig::default()
        };
        assert_eq!(configured_storage_root(user, &custom), Path::new("/mnt/cp"));
        assert_eq!(data_dir(Path::new("/mnt/cp")), Path::new("/mnt/cp/data"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_storage_root_stays_in_the_user_dir() {
        let user = Path::new("/u");
        let custom = AppConfig {
            use_default_storage_path: false,
            storage_path: "/live/data".to_string(),
            ..AppConfig::default()
        };
        assert_eq!(storage_root(user, &custom), user);
    }

    #[test]
    fn resolve_xdg_download_dir_honors_absolute_xdg_config_home_and_expands_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let default_cfg = home.join(".config");
        let custom_cfg = dir.path().join("custom-config");
        std::fs::create_dir_all(&default_cfg).unwrap();
        std::fs::create_dir_all(&custom_cfg).unwrap();

        std::fs::write(
            default_cfg.join("user-dirs.dirs"),
            "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Default Downloads\"\n",
        )
        .unwrap();
        std::fs::write(
            custom_cfg.join("user-dirs.dirs"),
            "XDG_DOWNLOAD_DIR=\"${HOME}/Custom Downloads\"\n",
        )
        .unwrap();

        // Absolute XDG_CONFIG_HOME takes precedence over ~/.config.
        assert_eq!(
            resolve_xdg_download_dir(&home, Some(custom_cfg.as_os_str())),
            Some(home.join("Custom Downloads"))
        );
        // Relative XDG_CONFIG_HOME is ignored per XDG Base Directory Specification.
        assert_eq!(
            resolve_xdg_download_dir(&home, Some(OsStr::new("relative/config"))),
            Some(home.join("Default Downloads"))
        );
        assert_eq!(
            resolve_xdg_download_dir(&home, None),
            Some(home.join("Default Downloads"))
        );

        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME\"", &home),
            Some(home.clone())
        );
        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME//Downloads\"", &home),
            Some(home.join("Downloads"))
        );
        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"${HOME}//Documents/Incoming\"", &home),
            Some(home.join("Documents/Incoming"))
        );
        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME//\"", &home),
            Some(home.clone())
        );
        let abs_dir = dir.path().join("downloads");
        assert_eq!(
            parse_xdg_download_dir(
                &format!("XDG_DOWNLOAD_DIR=\"{}\"", abs_dir.display()),
                &home
            ),
            Some(abs_dir)
        );
        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"relative/downloads\"", &home),
            None
        );
    }
}
