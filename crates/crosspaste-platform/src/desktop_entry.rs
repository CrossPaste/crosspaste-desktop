//! Parsing helpers for freedesktop `.desktop` application entries.

/// Parses a freedesktop `.desktop` file's `[Desktop Entry]` `StartupWMClass` (or strips the
/// `.desktop` suffix from `file_name` when absent), matching Kotlin `LinuxDesktopEntry.sourceName`.
pub fn parse_linux_desktop_source_name(content: &str, file_name: &str) -> String {
    let mut in_desktop_entry = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_desktop_entry
            && let Some(val) = line.strip_prefix("StartupWMClass=")
            && !val.trim().is_empty()
        {
            return val.trim().to_owned();
        }
    }
    if file_name.len() >= ".desktop".len()
        && file_name[file_name.len() - ".desktop".len()..].eq_ignore_ascii_case(".desktop")
    {
        file_name[..file_name.len() - ".desktop".len()].to_owned()
    } else {
        file_name.to_owned()
    }
}
