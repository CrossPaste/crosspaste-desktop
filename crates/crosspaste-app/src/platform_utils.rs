//! Port of Kotlin `DesktopPlatformUtils.detectPlatform`: this machine's [`Platform`], which
//! peers show for it. The values follow the JVM system properties Kotlin reads (`os.name`,
//! `os.arch`, `os.version`), so a device looks the same whichever app runs on it.

use std::sync::OnceLock;

use crosspaste_core::platform::Platform;

/// Detected once: the OS version needs a process or a file read.
pub fn platform() -> &'static Platform {
    static PLATFORM: OnceLock<Platform> = OnceLock::new();
    PLATFORM.get_or_init(detect_platform)
}

fn detect_platform() -> Platform {
    let arch = jvm_arch(std::env::consts::OS, std::env::consts::ARCH);
    Platform {
        name: platform_name().into(),
        bit_mode: if arch.contains("64") { 64 } else { 32 },
        arch,
        version: os_version(),
    }
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        Platform::MACOS
    } else if cfg!(windows) {
        Platform::WINDOWS
    } else if cfg!(target_os = "linux") {
        Platform::LINUX
    } else {
        Platform::UNKNOWN_OS
    }
}

/// JVM `os.arch`: `amd64` for x86-64 except on macOS, which reports `x86_64`.
fn jvm_arch(os: &str, arch: &str) -> String {
    match (os, arch) {
        ("macos", _) => arch.into(),
        (_, "x86_64") => "amd64".into(),
        (_, "x86") => "x86".into(),
        _ => arch.into(),
    }
}

/// JVM `os.version` on macOS: the product version.
#[cfg(target_os = "macos")]
fn os_version() -> String {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        Ok(_) => "Unknown".into(),
        Err(e) => {
            tracing::warn!("failed to run sw_vers: {e}");
            "Unknown".into()
        }
    }
}

/// Kotlin takes what follows `Windows ` in `os.name`, which the JVM derives from the build
/// number: `11` from build 22000 on, `10` before.
#[cfg(windows)]
fn os_version() -> String {
    let build = crate::device::reg_query(
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    );
    windows_version(build.as_deref())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_version(build: Option<&str>) -> String {
    match build.and_then(|build| build.parse::<u32>().ok()) {
        Some(build) if build >= 22000 => "11".into(),
        Some(_) => "10".into(),
        None => "Unknown".into(),
    }
}

/// Kotlin `LinuxPlatform.getOsVersion` from `/etc/os-release` (`NAME VERSION_ID`), else the
/// kernel version.
#[cfg(not(any(target_os = "macos", windows)))]
fn os_version() -> String {
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        return os_release_version(&content);
    }
    match std::fs::read_to_string("/proc/sys/kernel/osrelease") {
        Ok(kernel) => format!("Linux (Kernel {})", kernel.trim()),
        Err(_) => "Unknown".into(),
    }
}

#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
fn os_release_version(content: &str) -> String {
    let field = |key: &str| {
        content
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(|value| value.trim_matches('"').to_string())
            .unwrap_or_else(|| "Unknown".into())
    };
    format!("{} {}", field("NAME="), field("VERSION_ID="))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arch_follows_the_jvm() {
        assert_eq!(jvm_arch("macos", "aarch64"), "aarch64");
        assert_eq!(jvm_arch("macos", "x86_64"), "x86_64");
        assert_eq!(jvm_arch("windows", "x86_64"), "amd64");
        assert_eq!(jvm_arch("linux", "x86_64"), "amd64");
        assert_eq!(jvm_arch("linux", "aarch64"), "aarch64");
    }

    #[test]
    fn windows_version_follows_the_build() {
        assert_eq!(windows_version(Some("26100")), "11");
        assert_eq!(windows_version(Some("19045")), "10");
        assert_eq!(windows_version(None), "Unknown");
    }

    #[test]
    fn os_release_gives_name_and_version() {
        let content = "PRETTY_NAME=\"Ubuntu 24.04 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\n";
        assert_eq!(os_release_version(content), "Ubuntu 24.04");
        assert_eq!(os_release_version("ID=arch\n"), "Unknown Unknown");
    }

    #[test]
    fn this_machine_has_a_platform() {
        let platform = platform();
        assert!(platform.is_desktop(), "{platform:?}");
        assert_eq!(platform.bit_mode, 64);
        assert!(!platform.version.is_empty());
    }
}
