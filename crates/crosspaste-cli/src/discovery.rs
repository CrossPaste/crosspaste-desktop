//! Endpoint discovery (`cli-endpoint.json` / `cli-endpoint.dev.json`), D5 liveness probing,
//! and auto-launch helpers (1:1 port of Kotlin `CliConfigReader.kt`, `AppReadinessChecker.kt`,
//! `AppLauncher.kt`, `AppAutoStarter.kt`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crosspaste_cli_protocol::api::{
    CLI_DEV_ENDPOINT_FILE_NAME, CLI_ENDPOINT_FILE_NAME, CliStatusDto,
};
use crosspaste_cli_protocol::endpoint::CliEndpoint;
use crosspaste_cli_protocol::paths::{installed_default_user_dir, user_data_dir_override};

use crate::transport::CliClient;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(500);
const READY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppLiveness {
    Running,
    Starting,
    NotRunning,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MinimalAppConfig {
    #[serde(default = "default_true")]
    use_default_storage_path: bool,
    #[serde(default)]
    storage_path: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct CliConfigReader {
    default_user_data_dir: PathBuf,
    active_endpoint_path: Option<PathBuf>,
    dev_endpoint_active: bool,
    using_override: bool,
}

impl CliConfigReader {
    pub fn for_current_env() -> Result<Self, String> {
        if let Some(override_dir) = user_data_dir_override() {
            return Ok(Self {
                default_user_data_dir: override_dir,
                active_endpoint_path: None,
                dev_endpoint_active: false,
                using_override: true,
            });
        }
        let default_dir = installed_default_user_dir()
            .map_err(|e| format!("Failed to resolve user data directory: {e}"))?;
        Ok(Self {
            default_user_data_dir: default_dir,
            active_endpoint_path: None,
            dev_endpoint_active: false,
            using_override: false,
        })
    }

    pub fn new_with_dir(default_user_data_dir: PathBuf, using_override: bool) -> Self {
        Self {
            default_user_data_dir,
            active_endpoint_path: None,
            dev_endpoint_active: false,
            using_override,
        }
    }

    pub fn is_dev_endpoint_active(&self) -> bool {
        self.dev_endpoint_active
    }

    pub fn set_dev_endpoint_active(&mut self, active: bool) {
        self.dev_endpoint_active = active;
        if active {
            self.active_endpoint_path = Some(self.dev_endpoint_file_path());
        } else if self.active_endpoint_path.as_deref()
            == Some(self.dev_endpoint_file_path().as_path())
        {
            self.active_endpoint_path = None;
        }
    }

    /// Primary endpoint path inside the instance's own user directory (`app.lock` / `appConfig.json`).
    /// Independent of custom `storagePath` and build mode (debug vs release).
    pub fn primary_endpoint_file_path(&self) -> PathBuf {
        self.default_user_data_dir.join(CLI_ENDPOINT_FILE_NAME)
    }

    /// Optional fallback endpoint path inside a custom `storagePath` configured in `appConfig.json`,
    /// used only on non-Windows default installs (without `CROSSPASTE_USER_DATA_DIR`) to retain
    /// compatibility with legacy Kotlin desktop builds that published `cli-endpoint.json` in the
    /// custom storage directory.
    pub fn legacy_storage_endpoint_file_path(&self) -> Option<PathBuf> {
        self.legacy_storage_endpoint_file_path_for(cfg!(windows))
    }

    fn legacy_storage_endpoint_file_path_for(&self, is_windows: bool) -> Option<PathBuf> {
        if self.using_override || is_windows {
            return None;
        }
        let config_path = self.default_user_data_dir.join("appConfig.json");
        let cfg = fs::read_to_string(config_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<MinimalAppConfig>(&raw).ok())
            .unwrap_or_default();
        if cfg.use_default_storage_path || cfg.storage_path.trim().is_empty() {
            return None;
        }
        let candidate = PathBuf::from(cfg.storage_path).join(CLI_ENDPOINT_FILE_NAME);
        if candidate == self.primary_endpoint_file_path() {
            None
        } else {
            Some(candidate)
        }
    }

    pub fn dev_endpoint_file_path(&self) -> PathBuf {
        self.default_user_data_dir.join(CLI_DEV_ENDPOINT_FILE_NAME)
    }

    pub fn resolve_endpoint_file_path(&self) -> PathBuf {
        if let Some(active) = &self.active_endpoint_path {
            active.clone()
        } else if self.dev_endpoint_active {
            self.dev_endpoint_file_path()
        } else {
            self.primary_endpoint_file_path()
        }
    }

    pub fn read_active_endpoint(&self) -> Option<CliEndpoint> {
        read_endpoint_file(&self.resolve_endpoint_file_path())
    }
}

pub fn read_endpoint_file(path: &Path) -> Option<CliEndpoint> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<CliEndpoint>(&raw).ok()
}

pub async fn probe_liveness(config_reader: &mut CliConfigReader) -> AppLiveness {
    config_reader.active_endpoint_path = None;
    config_reader.dev_endpoint_active = false;

    let primary_path = config_reader.primary_endpoint_file_path();
    let primary = read_endpoint_file(&primary_path);
    if let Some(ref ep) = primary
        && probe_endpoint(ep).await
    {
        config_reader.active_endpoint_path = Some(primary_path);
        return AppLiveness::Running;
    }

    let legacy_endpoint = if !config_reader.using_override {
        if let Some(legacy_path) = config_reader.legacy_storage_endpoint_file_path() {
            let legacy_ep = read_endpoint_file(&legacy_path);
            if let Some(ref ep) = legacy_ep
                && probe_endpoint(ep).await
            {
                config_reader.active_endpoint_path = Some(legacy_path);
                return AppLiveness::Running;
            }
            legacy_ep
        } else {
            None
        }
    } else {
        None
    };

    if !config_reader.using_override {
        let dev_path = config_reader.dev_endpoint_file_path();
        if let Some(dev_ep) = read_endpoint_file(&dev_path)
            && probe_endpoint(&dev_ep).await
        {
            config_reader.dev_endpoint_active = true;
            config_reader.active_endpoint_path = Some(dev_path);
            return AppLiveness::Running;
        }
    }

    if let Some(primary) = primary
        && is_process_alive(primary.pid)
    {
        return AppLiveness::Starting;
    }
    if let Some(legacy) = legacy_endpoint
        && is_process_alive(legacy.pid)
    {
        return AppLiveness::Starting;
    }
    AppLiveness::NotRunning
}

pub async fn wait_for_app_ready(config_reader: &mut CliConfigReader) -> bool {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if probe_liveness(config_reader).await == AppLiveness::Running {
            return true;
        }
        tokio::time::sleep(READY_POLL_INTERVAL).await;
    }
    false
}

pub async fn probe_endpoint(endpoint: &CliEndpoint) -> bool {
    let client = CliClient::new(endpoint.clone());
    match client
        .get_json::<CliStatusDto>("/cli/status", Some(PROBE_TIMEOUT))
        .await
    {
        Ok(status) => status.app_instance_id == endpoint.app_instance_id,
        Err(_) => false,
    }
}

pub fn is_process_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(pid_t) = i32::try_from(pid) else {
            return false;
        };
        let rc = unsafe { libc::kill(pid_t, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let Ok(pid_u32) = u32::try_from(pid) else {
            return false;
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid_u32);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code) != 0;
            CloseHandle(handle);
            ok && exit_code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

pub fn is_gui_environment() -> bool {
    if cfg!(target_os = "macos") || cfg!(windows) {
        return true;
    }
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// Resolves the packaged desktop GUI application target relative to the running CLI binary.
/// Never falls back to the CLI binary itself for GUI launches.
pub fn resolve_gui_launch_target() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
    resolve_gui_launch_target_from_exe(&resolved_exe)
}

pub(crate) fn resolve_gui_launch_target_from_exe(resolved_exe: &Path) -> Option<PathBuf> {
    let bin_dir = resolved_exe.parent()?;

    if cfg!(target_os = "macos") {
        // CrossPaste.app/Contents/Resources/bin/crosspaste-cli -> CrossPaste.app
        if let Some(app_bundle) = bin_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            && app_bundle
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            && app_bundle.exists()
        {
            return Some(app_bundle.to_path_buf());
        }
        let standard = PathBuf::from("/Applications/CrossPaste.app");
        if standard.exists() {
            return Some(standard);
        }
        None
    } else if cfg!(windows) {
        // Packaged WinUI 3 layout: <root>\CrossPaste.exe alongside <root>\bin\crosspaste-cli.exe
        // (keep CrossPaste.Windows.exe as fallback for older prototype directories).
        for ancestor in [
            bin_dir.parent(),
            bin_dir.parent().and_then(Path::parent),
            Some(bin_dir),
        ]
        .into_iter()
        .flatten()
        {
            for exe_name in ["CrossPaste.exe", "CrossPaste.Windows.exe"] {
                let candidate = ancestor.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
                let bin_candidate = ancestor.join("bin").join(exe_name);
                if bin_candidate.is_file() {
                    return Some(bin_candidate);
                }
            }
        }
        None
    } else {
        // Linux GUI shell binary is `crosspaste-linux`. Never fall back to the CLI binary itself.
        for ancestor in [
            Some(bin_dir),
            bin_dir.parent(),
            bin_dir.parent().and_then(Path::parent),
            bin_dir
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent),
        ]
        .into_iter()
        .flatten()
        {
            let direct = ancestor.join("crosspaste-linux");
            if direct.is_file() {
                return Some(direct);
            }
            let in_bin = ancestor.join("bin").join("crosspaste-linux");
            if in_bin.is_file() {
                return Some(in_bin);
            }
        }
        None
    }
}

/// Resolved Linux GUI or headless launch command for CLI auto-start (`crosspaste --start`).
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinuxGuiLaunchSpec {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub clear_argv0: bool,
}

/// Resolves the Linux headless daemon launch command from the running CLI binary.
///
/// Inside a validated AppImage, routes headless auto-start through the outer `$APPIMAGE`
/// (preserving `--appimage-extract-and-run` when active and clearing `ARGV0`) so the background
/// daemon owns an independent AppImage mount/extraction lifecycle instead of referencing the
/// parent CLI invocation's ephemeral `/tmp/.mount_*` or `/tmp/appimage_extracted_*` directory.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_linux_headless_launch_spec(
    resolved_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    extract_env: Option<&std::ffi::OsStr>,
) -> LinuxGuiLaunchSpec {
    let persistent = crosspaste_cli_protocol::linux_exec::resolve_linux_persistent_executable_info(
        resolved_exe,
        appimage,
        appdir,
        extract_env,
    );
    if persistent.is_appimage {
        let mut args = Vec::new();
        if persistent.appimage_extract_and_run {
            args.push("--appimage-extract-and-run".to_owned());
        }
        // Pass `--headless` directly (without `--cli`) so `AppRun` handles it regardless of
        // whether the outer AppImage file is named `CrossPaste-*.AppImage` or `crosspaste`.
        args.push("--headless".to_owned());
        return LinuxGuiLaunchSpec {
            executable: persistent.path,
            args,
            clear_argv0: true,
        };
    }
    LinuxGuiLaunchSpec {
        executable: resolved_exe.to_path_buf(),
        args: vec!["--headless".to_owned()],
        clear_argv0: false,
    }
}

/// Resolves the Linux GUI launch command from the running CLI binary.
///
/// Inside a validated AppImage, routes GUI auto-start through the outer `$APPIMAGE` (preserving
/// `--appimage-extract-and-run` when active and clearing `ARGV0`) so `AppRun` initializes the
/// bundled GTK4 runtime, GLib schemas, and GDK-Pixbuf loaders regardless of `patchelf`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_linux_gui_launch_spec(
    resolved_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    extract_env: Option<&std::ffi::OsStr>,
) -> Option<LinuxGuiLaunchSpec> {
    let persistent = crosspaste_cli_protocol::linux_exec::resolve_linux_persistent_executable_info(
        resolved_exe,
        appimage,
        appdir,
        extract_env,
    );
    if persistent.is_appimage {
        // Confirm the AppImage actually bundles the Linux GUI binary before launching it.
        let has_gui = resolve_linux_gui_binary_from_exe(resolved_exe).is_some();
        if has_gui {
            let mut args = Vec::new();
            if persistent.appimage_extract_and_run {
                args.push("--appimage-extract-and-run".to_owned());
            }
            return Some(LinuxGuiLaunchSpec {
                executable: persistent.path,
                args,
                clear_argv0: true,
            });
        }
    }
    let gui_bin = resolve_linux_gui_binary_from_exe(resolved_exe)?;
    Some(LinuxGuiLaunchSpec {
        executable: gui_bin,
        args: Vec::new(),
        clear_argv0: false,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_linux_gui_binary_from_exe(resolved_exe: &Path) -> Option<PathBuf> {
    let bin_dir = resolved_exe.parent()?;
    // Linux GUI shell binary is `crosspaste-linux`. Never fall back to the CLI binary itself.
    for ancestor in [
        Some(bin_dir),
        bin_dir.parent(),
        bin_dir.parent().and_then(Path::parent),
        bin_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent),
    ]
    .into_iter()
    .flatten()
    {
        let direct = ancestor.join("crosspaste-linux");
        if direct.is_file() {
            return Some(direct);
        }
        let in_bin = ancestor.join("bin").join("crosspaste-linux");
        if in_bin.is_file() {
            return Some(in_bin);
        }
    }
    None
}

pub fn launch_app(gui_environment: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = gui_environment;
        let Some(target) = resolve_gui_launch_target() else {
            return false;
        };
        Command::new("/usr/bin/open")
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(target_os = "linux")]
    {
        if gui_environment {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
            let Some(spec) = resolve_linux_gui_launch_spec(
                &resolved_exe,
                std::env::var_os("APPIMAGE").as_deref(),
                std::env::var_os("APPDIR").as_deref(),
                std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
            ) else {
                return false;
            };
            let mut cmd = Command::new(&spec.executable);
            cmd.args(&spec.args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if spec.clear_argv0 {
                cmd.env_remove("ARGV0");
            }
            cmd.spawn().is_ok()
        } else {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
            let spec = resolve_linux_headless_launch_spec(
                &resolved_exe,
                std::env::var_os("APPIMAGE").as_deref(),
                std::env::var_os("APPDIR").as_deref(),
                std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
            );
            let mut cmd = Command::new(&spec.executable);
            cmd.args(&spec.args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if spec.clear_argv0 {
                cmd.env_remove("ARGV0");
            }
            cmd.spawn().is_ok()
        }
    }

    #[cfg(windows)]
    {
        let _ = gui_environment;
        let Some(target) = resolve_gui_launch_target() else {
            return false;
        };
        let launch_target = normalize_windows_spawn_path(&target);
        Command::new(&launch_target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = gui_environment;
        false
    }
}

/// Strips Windows `\\?\` verbatim drive/UNC prefixes when the resulting Win32 path fits within
/// `MAX_PATH` (`< 260` UTF-16 code units) so child WinUI 3 / MSIX processes receive a standard
/// executable path in `GetModuleFileNameW` instead of a verbatim prefix.
#[cfg(any(windows, test))]
fn normalize_windows_spawn_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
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
            return path.to_path_buf();
        }
    } else {
        return path.to_path_buf();
    };
    if stripped.encode_utf16().count() < 260 {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_paths_stay_in_user_dir_with_legacy_unix_fallback_only_without_override() {
        let dir = tempfile::tempdir().unwrap();
        let custom_storage = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("appConfig.json"),
            serde_json::json!({
                "useDefaultStoragePath": false,
                "storagePath": custom_storage.path().to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();

        // Explicit CROSSPASTE_USER_DATA_DIR override: always targets `dir/cli-endpoint.json`
        // and never falls back to a custom `storagePath` (prevents cross-instance misrouting).
        let override_reader = CliConfigReader::new_with_dir(dir.path().to_path_buf(), true);
        assert_eq!(
            override_reader.primary_endpoint_file_path(),
            dir.path().join(CLI_ENDPOINT_FILE_NAME)
        );
        assert_eq!(
            override_reader.legacy_storage_endpoint_file_path_for(false),
            None
        );
        assert_eq!(
            override_reader.legacy_storage_endpoint_file_path_for(true),
            None
        );

        // Default install without override: primary is still `dir/cli-endpoint.json`, while Unix
        // retains a fallback to `storagePath/cli-endpoint.json` for legacy Kotlin desktop builds.
        let default_reader = CliConfigReader::new_with_dir(dir.path().to_path_buf(), false);
        assert_eq!(
            default_reader.primary_endpoint_file_path(),
            dir.path().join(CLI_ENDPOINT_FILE_NAME)
        );
        assert_eq!(
            default_reader.legacy_storage_endpoint_file_path_for(false),
            Some(custom_storage.path().join(CLI_ENDPOINT_FILE_NAME))
        );
        assert_eq!(
            default_reader.legacy_storage_endpoint_file_path_for(true),
            None
        );
    }

    #[test]
    fn gui_launch_target_never_falls_back_to_cli_binary() {
        let dir = tempfile::tempdir().unwrap();
        let cli_bin = dir.path().join("bin").join("crosspaste");
        fs::create_dir_all(cli_bin.parent().unwrap()).unwrap();
        fs::write(&cli_bin, b"cli").unwrap();

        let resolved = resolve_gui_launch_target_from_exe(&cli_bin);
        assert_ne!(resolved.as_deref(), Some(cli_bin.as_path()));

        #[cfg(target_os = "macos")]
        {
            let bundle_cli = dir
                .path()
                .join("CrossPaste.app")
                .join("Contents")
                .join("Resources")
                .join("bin")
                .join("crosspaste-cli");
            fs::create_dir_all(bundle_cli.parent().unwrap()).unwrap();
            fs::write(&bundle_cli, b"cli").unwrap();
            assert_eq!(
                resolve_gui_launch_target_from_exe(&bundle_cli),
                Some(dir.path().join("CrossPaste.app"))
            );
        }

        #[cfg(target_os = "linux")]
        {
            assert_eq!(resolved, None);
            let gui_bin = dir.path().join("bin").join("crosspaste-linux");
            fs::write(&gui_bin, b"gui").unwrap();
            assert_eq!(resolve_gui_launch_target_from_exe(&cli_bin), Some(gui_bin));
        }

        #[cfg(windows)]
        {
            assert_eq!(resolved, None);
            let legacy_bin = dir.path().join("CrossPaste.Windows.exe");
            fs::write(&legacy_bin, b"legacy").unwrap();
            assert_eq!(
                resolve_gui_launch_target_from_exe(&cli_bin),
                Some(legacy_bin)
            );
            let gui_bin = dir.path().join("CrossPaste.exe");
            fs::write(&gui_bin, b"gui").unwrap();
            assert_eq!(resolve_gui_launch_target_from_exe(&cli_bin), Some(gui_bin));
        }
    }

    #[test]
    fn linux_appimage_cli_launches_gui_through_outer_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let extracted = dir.path().join("appimage_extracted_xyz");
        let usr_bin = extracted.join("usr/bin");
        fs::create_dir_all(&usr_bin).unwrap();
        let cli = usr_bin.join("crosspaste");
        let gui = usr_bin.join("crosspaste-linux");
        fs::write(&cli, b"cli").unwrap();
        fs::write(&gui, b"gui").unwrap();

        let outer = dir.path().join("crosspaste-3.0.0-linux-arm64.AppImage");
        fs::write(&outer, b"appimage").unwrap();

        // Extract-and-run AppImage routes via outer AppImage with --appimage-extract-and-run and clears ARGV0.
        let spec = resolve_linux_gui_launch_spec(
            &cli,
            Some(outer.as_os_str()),
            Some(extracted.as_os_str()),
            None,
        )
        .expect("appimage gui launch spec");
        assert_eq!(spec.executable, outer);
        assert_eq!(spec.args, vec!["--appimage-extract-and-run"]);
        assert!(spec.clear_argv0);

        // FUSE-mounted AppImage omits --appimage-extract-and-run unless env requests it.
        let mount_dir = dir.path().join(".mount_CrossP123");
        let mount_bin = mount_dir.join("usr/bin");
        fs::create_dir_all(&mount_bin).unwrap();
        let mount_cli = mount_bin.join("crosspaste");
        let mount_gui = mount_bin.join("crosspaste-linux");
        fs::write(&mount_cli, b"cli").unwrap();
        fs::write(&mount_gui, b"gui").unwrap();

        let fuse_spec = resolve_linux_gui_launch_spec(
            &mount_cli,
            Some(outer.as_os_str()),
            Some(mount_dir.as_os_str()),
            None,
        )
        .expect("fuse appimage gui launch spec");
        assert_eq!(fuse_spec.executable, outer);
        assert!(fuse_spec.args.is_empty());
        assert!(fuse_spec.clear_argv0);

        // Standard (non-AppImage) install launches sibling `crosspaste-linux` directly.
        let direct_spec =
            resolve_linux_gui_launch_spec(&cli, None, None, None).expect("direct gui launch spec");
        assert_eq!(direct_spec.executable, gui);
        assert!(direct_spec.args.is_empty());
        assert!(!direct_spec.clear_argv0);
    }

    #[test]
    fn linux_appimage_headless_launch_routes_through_outer_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let extracted = dir.path().join("appimage_extracted_xyz");
        let usr_bin = extracted.join("usr/bin");
        fs::create_dir_all(&usr_bin).unwrap();
        let cli = usr_bin.join("crosspaste");
        fs::write(&cli, b"cli").unwrap();

        let outer = dir.path().join("测试 应用 CrossPaste.AppImage");
        fs::write(&outer, b"appimage").unwrap();

        let spec = resolve_linux_headless_launch_spec(
            &cli,
            Some(outer.as_os_str()),
            Some(extracted.as_os_str()),
            None,
        );
        assert_eq!(spec.executable, outer);
        assert_eq!(spec.args, vec!["--appimage-extract-and-run", "--headless"]);
        assert!(spec.clear_argv0);

        let mount_dir = dir.path().join(".mount_CrossP123");
        let mount_bin = mount_dir.join("usr/bin");
        fs::create_dir_all(&mount_bin).unwrap();
        let mount_cli = mount_bin.join("crosspaste");
        fs::write(&mount_cli, b"cli").unwrap();

        let fuse_spec = resolve_linux_headless_launch_spec(
            &mount_cli,
            Some(outer.as_os_str()),
            Some(mount_dir.as_os_str()),
            None,
        );
        assert_eq!(fuse_spec.executable, outer);
        assert_eq!(fuse_spec.args, vec!["--headless"]);
        assert!(fuse_spec.clear_argv0);

        let direct_spec = resolve_linux_headless_launch_spec(&cli, None, None, None);
        assert_eq!(direct_spec.executable, cli);
        assert_eq!(direct_spec.args, vec!["--headless"]);
        assert!(!direct_spec.clear_argv0);
    }

    #[test]
    fn windows_spawn_path_strips_short_verbatim_drive_and_unc_but_keeps_long_or_volume() {
        assert_eq!(
            normalize_windows_spawn_path(Path::new(r"\\?\C:\Program Files\测试\CrossPaste.exe")),
            PathBuf::from(r"C:\Program Files\测试\CrossPaste.exe")
        );
        // Non-ASCII first directory component right after `<drive>:\` (byte index 3..4 sits
        // inside a multi-byte UTF-8 character and must never panic).
        assert_eq!(
            normalize_windows_spawn_path(Path::new(r"\\?\D:\应用\CrossPaste.exe")),
            PathBuf::from(r"D:\应用\CrossPaste.exe")
        );
        assert_eq!(
            normalize_windows_spawn_path(Path::new(r"\\?\C:\équipe\CrossPaste.exe")),
            PathBuf::from(r"C:\équipe\CrossPaste.exe")
        );
        assert_eq!(
            normalize_windows_spawn_path(Path::new(r"\\?\UNC\server\share\CrossPaste.exe")),
            PathBuf::from(r"\\server\share\CrossPaste.exe")
        );
        assert_eq!(
            normalize_windows_spawn_path(Path::new(r"\\?\Unc\服务器\共享\CrossPaste.exe")),
            PathBuf::from(r"\\服务器\共享\CrossPaste.exe")
        );
        let volume = Path::new(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\CrossPaste.exe");
        assert_eq!(normalize_windows_spawn_path(volume), volume);
        let long = PathBuf::from(format!(r"\\?\C:\{}\CrossPaste.exe", "a".repeat(260)));
        assert_eq!(normalize_windows_spawn_path(&long), long);
    }
}
