//! Parsing and icon resolution helpers for freedesktop `.desktop` application entries
//! (`[Desktop Entry]` group), ported from Kotlin `LinuxDesktopEntry.kt`.

use std::path::Path;

/// Reads `key=` from the `[Desktop Entry]` group, returning `None` when absent or empty.
pub fn value(content: &str, key: &str) -> Option<String> {
    let mut in_desktop_entry = false;
    let prefix = format!("{key}=");
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_desktop_entry && let Some(val) = line.strip_prefix(&prefix) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
            return None;
        }
    }
    None
}

/// Reads the `Icon=` key from the `[Desktop Entry]` group.
pub fn parse_icon_name(content: &str) -> Option<String> {
    value(content, "Icon")
}

/// Parses a freedesktop `.desktop` file's `[Desktop Entry]` `StartupWMClass` (or strips the
/// `.desktop` suffix from `file_name` when absent), matching Kotlin `LinuxDesktopEntry.sourceName`.
pub fn parse_linux_desktop_source_name(content: &str, file_name: &str) -> String {
    value(content, "StartupWMClass").unwrap_or_else(|| strip_desktop_suffix(file_name).to_owned())
}

/// Resolves and renders the PNG icon referenced by a freedesktop `.desktop` file on Linux.
///
/// Always returns `None` on non-Linux platforms.
pub fn read_desktop_file_icon_png(desktop_path: &Path) -> Option<Vec<u8>> {
    #[cfg(target_os = "linux")]
    {
        crate::linux::app_icon::read_desktop_file_icon_png_default(desktop_path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = desktop_path;
        None
    }
}

fn strip_desktop_suffix(file_name: &str) -> &str {
    const SUFFIX: &[u8] = b".desktop";
    if file_name.len() >= SUFFIX.len()
        && file_name.as_bytes()[file_name.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX)
    {
        &file_name[..file_name.len() - SUFFIX.len()]
    } else {
        file_name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_desktop_entry_group() {
        let content = "\
[Desktop Entry]
Name=Firefox
Icon=firefox
StartupWMClass=firefox-esr

[Desktop Action new-window]
Name=New Window
Icon=window-new
";
        assert_eq!(value(content, "Icon").as_deref(), Some("firefox"));
        assert_eq!(parse_icon_name(content).as_deref(), Some("firefox"));
        assert_eq!(
            parse_linux_desktop_source_name(content, "org.mozilla.firefox.desktop"),
            "firefox-esr"
        );
    }

    #[test]
    fn falls_back_to_file_stem_without_startup_wm_class() {
        let content = "[Desktop Entry]\nName=Terminal\n";
        assert_eq!(
            parse_linux_desktop_source_name(content, "org.gnome.Terminal.DESKTOP"),
            "org.gnome.Terminal"
        );
        // Non-.desktop multibyte filenames whose `len() - 8` falls inside a UTF-8 char must not panic.
        assert_eq!(parse_linux_desktop_source_name("", "中文应用"), "中文应用");
        assert_eq!(
            parse_linux_desktop_source_name("", "测试文件.txt"),
            "测试文件.txt"
        );
        assert_eq!(
            parse_linux_desktop_source_name("", "🚀工具.desktop"),
            "🚀工具"
        );
    }
}
