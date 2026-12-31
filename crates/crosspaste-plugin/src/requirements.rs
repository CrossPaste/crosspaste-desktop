//! Port of Kotlin `com.crosspaste.plugin.PluginRequirements`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crosspaste_core::platform::Platform;

/// Directories an app launched from Finder or the Dock lacks on its PATH but where users install
/// tools plugins need (Homebrew). Requirement checks and the plugin process both use them, so they
/// agree on what is available.
pub fn plugin_extra_path_dirs(platform: &Platform) -> Vec<String> {
    if platform.is_macos() {
        vec!["/opt/homebrew/bin".to_owned(), "/usr/local/bin".to_owned()]
    } else {
        Vec::new()
    }
}

/// Returns the entries of `requires` that cannot be found as executables, looked up the way the
/// plugin process will see them: on the inherited PATH (plus PATHEXT on Windows, and optional
/// `extra_dirs` such as Homebrew on macOS), or directly when an entry is itself a path.
pub fn find_missing_executables(
    requires: &[String],
    env: &HashMap<String, String>,
    is_windows: bool,
    extra_dirs: &[String],
) -> Vec<String> {
    let raw_path = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.as_str());
    let path_separator = if is_windows { ';' } else { ':' };

    let mut path_dirs: Vec<String> = Vec::new();
    if let Some(raw) = raw_path {
        for segment in raw.split(path_separator) {
            let trimmed = segment.trim();
            let unquoted = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(trimmed);
            if !unquoted.is_empty() && !path_dirs.iter().any(|existing| existing == unquoted) {
                path_dirs.push(unquoted.to_owned());
            }
        }
    }
    for dir in extra_dirs {
        if !dir.is_empty() && !path_dirs.iter().any(|existing| existing == dir) {
            path_dirs.push(dir.clone());
        }
    }

    let raw_pathext = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, v)| v.as_str())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let windows_extensions: Vec<String> = raw_pathext
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            if ext.starts_with('.') {
                ext.to_owned()
            } else {
                format!(".{ext}")
            }
        })
        .collect();

    requires
        .iter()
        .filter(|name| {
            if !is_safe_requirement_entry(name) {
                return true;
            }
            let candidates: Vec<PathBuf> = if name.contains('/') || name.contains('\\') {
                vec![PathBuf::from(name.as_str())]
            } else {
                path_dirs
                    .iter()
                    .map(|dir| Path::new(dir).join(name.as_str()))
                    .collect()
            };

            let extensions: Vec<&str> = if is_windows {
                let name_bytes = name.as_bytes();
                let has_exec_ext = windows_extensions.iter().any(|ext| {
                    let ext_bytes = ext.as_bytes();
                    name_bytes.len() >= ext_bytes.len()
                        && name_bytes[name_bytes.len() - ext_bytes.len()..]
                            .eq_ignore_ascii_case(ext_bytes)
                });
                if has_exec_ext {
                    vec![""]
                } else {
                    windows_extensions.iter().map(String::as_str).collect()
                }
            } else {
                vec![""]
            };

            !candidates.iter().any(|base| {
                extensions.iter().any(|ext| {
                    let candidate = if ext.is_empty() {
                        base.clone()
                    } else {
                        let mut os = base.as_os_str().to_os_string();
                        os.push(ext);
                        PathBuf::from(os)
                    };
                    is_executable_file(&candidate, is_windows)
                })
            })
        })
        .cloned()
        .collect()
}

/// Validates a `manifest.platforms.<os>.requires` entry before touching the filesystem so
/// background scanning of disabled plugins cannot probe UNC/SMB shares, Win32 device paths,
/// or CWD-relative traversal paths.
fn is_safe_requirement_entry(name: &str) -> bool {
    if name.is_empty()
        || name.trim() != name
        || name.chars().any(char::is_control)
        || name == "."
        || name == ".."
        || name.starts_with("\\\\")
        || name.starts_with("//")
    {
        return false;
    }
    if !name.contains('/') && !name.contains('\\') {
        return !name.contains(':');
    }
    if name.ends_with(['/', '\\']) {
        return false;
    }
    let path = Path::new(name);
    if !path.is_absolute() {
        return false;
    }
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => return false,
            std::path::Component::Prefix(prefix)
                if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) =>
            {
                return false;
            }
            _ => {}
        }
    }
    // Reject `..` segments even across mixed separators on Unix.
    !name.split(['/', '\\']).any(|segment| segment == "..")
}

fn is_executable_file(path: &Path, is_windows: bool) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if is_windows {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_file(dir: &Path, name: &str, executable: bool) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if executable { 0o755 } else { 0o644 };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let _ = executable;
        path
    }

    #[test]
    fn finds_executables_on_path_and_by_explicit_path() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "tool", true);
        let explicit = create_file(dir.path(), "explicit", true);

        let env = HashMap::from([(
            "PATH".to_owned(),
            format!("/nonexistent:{}", dir.path().display()),
        )]);
        let missing = find_missing_executables(
            &[
                "tool".to_owned(),
                "absent".to_owned(),
                explicit.to_string_lossy().into_owned(),
            ],
            &env,
            false,
            &[],
        );
        assert_eq!(missing, vec!["absent"]);
    }

    #[cfg(unix)]
    #[test]
    fn non_executable_files_do_not_count_on_posix() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "plain", false);
        let env = HashMap::from([("PATH".to_owned(), dir.path().to_string_lossy().into_owned())]);
        let missing = find_missing_executables(&["plain".to_owned()], &env, false, &[]);
        assert_eq!(missing, vec!["plain"]);
    }

    #[test]
    fn windows_lookup_applies_pathext() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "curl.EXE", false);
        let env = HashMap::from([
            ("Path".to_owned(), dir.path().to_string_lossy().into_owned()),
            ("PATHEXT".to_owned(), ".COM;.EXE".to_owned()),
        ]);
        let missing =
            find_missing_executables(&["curl".to_owned(), "jq".to_owned()], &env, true, &[]);
        assert_eq!(missing, vec!["jq"]);
    }

    #[test]
    fn windows_lookup_rejects_extensionless_file() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "script", true);
        let env = HashMap::from([
            ("Path".to_owned(), dir.path().to_string_lossy().into_owned()),
            ("PATHEXT".to_owned(), ".COM;.EXE".to_owned()),
        ]);
        let missing = find_missing_executables(&["script".to_owned()], &env, true, &[]);
        assert_eq!(missing, vec!["script"]);
    }

    #[test]
    fn windows_lookup_accepts_file_with_explicit_executable_extension() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "tool.exe", false);
        let env = HashMap::from([
            ("Path".to_owned(), dir.path().to_string_lossy().into_owned()),
            ("PATHEXT".to_owned(), ".COM;.EXE".to_owned()),
        ]);
        let missing = find_missing_executables(&["tool.exe".to_owned()], &env, true, &[]);
        assert!(missing.is_empty());
    }

    #[test]
    fn search_includes_extra_dirs() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "brew-tool", true);
        let env = HashMap::from([("PATH".to_owned(), "/nonexistent".to_owned())]);
        let missing = find_missing_executables(
            &["brew-tool".to_owned()],
            &env,
            false,
            &[dir.path().to_string_lossy().into_owned()],
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn windows_lookup_handles_multibyte_unicode_names_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "工具.EXE", false);
        let env = HashMap::from([
            ("Path".to_owned(), dir.path().to_string_lossy().into_owned()),
            ("PATHEXT".to_owned(), ".COM;.EXE".to_owned()),
        ]);
        let missing =
            find_missing_executables(&["工具".to_owned(), "不存在".to_owned()], &env, true, &[]);
        assert_eq!(missing, vec!["不存在"]);
    }

    #[test]
    fn unsafe_requirement_entries_are_rejected_without_filesystem_probing() {
        let dir = tempfile::tempdir().unwrap();
        create_file(dir.path(), "tool", true);
        let env = HashMap::from([("PATH".to_owned(), dir.path().to_string_lossy().into_owned())]);

        let bad_entries: Vec<String> = [
            "",
            " ",
            ".",
            "..",
            "../tool",
            "./tool",
            "bin/tool",
            r"\\attacker.invalid\share\tool.exe",
            "//attacker.invalid/share/tool",
            r"\\.\pipe\crosspaste",
            r"\\?\C:\Windows\System32\cmd.exe",
            r"C:tool.exe",
            r"\Windows\System32\cmd.exe",
            "tool\0evil",
            "tool\nevil",
            "tool:ads",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let missing = find_missing_executables(&bad_entries, &env, cfg!(windows), &[]);
        assert_eq!(missing, bad_entries);
    }
}
