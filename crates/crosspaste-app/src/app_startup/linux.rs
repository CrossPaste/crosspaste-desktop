//! Linux XDG autostart backend (`~/.config/autostart/crosspaste.desktop`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crosspaste_core::app_info::APP_NAME;

use crate::paths;
use crate::persist::OneFilePersist;

use super::MINIMIZE_ARG;

/// Linux XDG autostart desktop entry filename used by Kotlin (`LinuxAppStartUpService`).
pub const LINUX_AUTOSTART_FILE: &str = "crosspaste.desktop";
const LINUX_AUTOSTART_REL_DIR: &str = ".config/autostart";

/// Linux XDG autostart manager (`$XDG_CONFIG_HOME/autostart/crosspaste.desktop`, defaulting to
/// `~/.config/autostart/crosspaste.desktop`), ported from Kotlin `LinuxAppStartUpService`.
pub struct LinuxAppStartUpService {
    desktop_file_path: PathBuf,
    executable_path: PathBuf,
    appimage_extract_and_run: bool,
}

impl LinuxAppStartUpService {
    pub fn new(home_dir: &Path, executable_path: impl Into<PathBuf>) -> Self {
        let desktop_file_path = home_dir
            .join(LINUX_AUTOSTART_REL_DIR)
            .join(LINUX_AUTOSTART_FILE);
        Self {
            desktop_file_path,
            executable_path: executable_path.into(),
            appimage_extract_and_run: false,
        }
    }

    pub fn with_config_dir(config_dir: &Path, executable_path: impl Into<PathBuf>) -> Self {
        let desktop_file_path = config_dir.join("autostart").join(LINUX_AUTOSTART_FILE);
        Self {
            desktop_file_path,
            executable_path: executable_path.into(),
            appimage_extract_and_run: false,
        }
    }

    pub fn with_appimage_extract_and_run(mut self, enabled: bool) -> Self {
        self.appimage_extract_and_run = enabled;
        self
    }

    pub fn for_current_app() -> io::Result<Self> {
        let current_exe = std::env::current_exe()?;
        let resolved = resolve_linux_persistent_executable_info(
            &current_exe,
            std::env::var_os("APPIMAGE").as_deref(),
            std::env::var_os("APPDIR").as_deref(),
            std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
        );
        let service = if let Some(xdg_config) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            Self::with_config_dir(&xdg_config, resolved.path)
        } else {
            let home_dir = paths::home_dir()?;
            Self::new(&home_dir, resolved.path)
        };
        Ok(service.with_appimage_extract_and_run(resolved.appimage_extract_and_run))
    }

    pub fn desktop_file_path(&self) -> &Path {
        &self.desktop_file_path
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        if enable_auto_start_up {
            self.make_auto_start_up();
        } else {
            self.remove_auto_start_up();
        }
    }

    pub fn is_auto_start_up(&self) -> bool {
        self.desktop_file_path.exists()
    }

    pub fn make_auto_start_up(&self) {
        let content = if let Ok(existing) = fs::read_to_string(&self.desktop_file_path) {
            let Some(refreshed) = refresh_linux_autostart_desktop(
                &existing,
                &self.executable_path,
                self.appimage_extract_and_run,
            ) else {
                return;
            };
            if refreshed == existing {
                return;
            }
            refreshed
        } else {
            render_linux_autostart_desktop(&self.executable_path, self.appimage_extract_and_run)
        };
        tracing::info!(
            path = %self.desktop_file_path.display(),
            "Make Linux auto startup"
        );
        if let Err(error) =
            OneFilePersist::new(self.desktop_file_path.clone()).save_bytes(content.as_bytes())
        {
            tracing::error!(
                path = %self.desktop_file_path.display(),
                %error,
                "Failed to make Linux auto startup"
            );
        }
    }

    pub fn remove_auto_start_up(&self) {
        if !self.is_auto_start_up() {
            return;
        }
        tracing::info!(
            path = %self.desktop_file_path.display(),
            "Remove Linux auto startup"
        );
        match fs::remove_file(&self.desktop_file_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::error!(
                    path = %self.desktop_file_path.display(),
                    %error,
                    "Failed to remove Linux auto startup"
                );
            }
        }
    }
}

pub use crosspaste_cli_protocol::linux_exec::{
    LinuxPersistentExecutable, is_appimage_extract_and_run, resolve_linux_persistent_executable,
    resolve_linux_persistent_executable_info,
};

const APPIMAGE_EXTRACT_AND_RUN_ARG: &str = "--appimage-extract-and-run";

fn render_linux_autostart_exec_value(
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> String {
    let exe_arg = format_desktop_exec_arg(&executable_path.to_string_lossy());
    let exec_cmd = if appimage_extract_and_run {
        format!("{exe_arg} {APPIMAGE_EXTRACT_AND_RUN_ARG} {MINIMIZE_ARG}")
    } else {
        format!("{exe_arg} {MINIMIZE_ARG}")
    };
    escape_desktop_entry_string(&exec_cmd)
}

fn render_linux_autostart_desktop(
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> String {
    let exec_value = render_linux_autostart_exec_value(executable_path, appimage_extract_and_run);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={APP_NAME}\n\
         Exec={exec_value}\n\
         Categories=Utility;\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=10\n\
         X-MATE-Autostart-Delay=10\n\
         X-KDE-autostart-after=panel"
    )
}

/// Refreshes only app-managed keys (`Exec` and legacy semicolon-less `Categories=Utility`) inside
/// an existing CrossPaste `[Desktop Entry]` autostart file, preserving desktop-environment or user
/// keys such as `Hidden=true` and `X-GNOME-Autostart-enabled=false`.
///
/// Returns `None` when `existing` is not a CrossPaste-managed desktop entry so unrelated custom
/// files are left untouched.
fn refresh_linux_autostart_desktop(
    existing: &str,
    executable_path: &Path,
    appimage_extract_and_run: bool,
) -> Option<String> {
    let expected_name = format!("Name={APP_NAME}");
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut is_crosspaste_name = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            continue;
        }
        if in_desktop_entry && trimmed == expected_name {
            is_crosspaste_name = true;
        }
    }
    if !saw_desktop_entry || !is_crosspaste_name {
        return None;
    }

    let exec_line = format!(
        "Exec={}",
        render_linux_autostart_exec_value(executable_path, appimage_extract_and_run)
    );
    let mut in_group = false;
    let mut saw_exec = false;
    let mut out_lines: Vec<String> = Vec::new();

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_group && !saw_exec {
                out_lines.push(exec_line.clone());
                saw_exec = true;
            }
            in_group = trimmed == "[Desktop Entry]";
            out_lines.push(line.to_owned());
            continue;
        }
        if in_group {
            if trimmed.starts_with("Exec=") {
                if !saw_exec {
                    out_lines.push(exec_line.clone());
                    saw_exec = true;
                }
                continue;
            }
            if trimmed == "Categories=Utility" {
                out_lines.push("Categories=Utility;".to_owned());
                continue;
            }
        }
        out_lines.push(line.to_owned());
    }
    if in_group && !saw_exec {
        out_lines.push(exec_line);
    }

    let mut refreshed = out_lines.join("\n");
    if existing.ends_with('\n') {
        refreshed.push('\n');
    }
    Some(refreshed)
}

/// Formats an executable path for the `Exec` command-line layer of the freedesktop Desktop Entry
/// specification (before Desktop Entry `string` value escaping).
///
/// Leaves clean paths untouched (matching Kotlin's `Exec=/path/to/crosspaste --minimize`) and
/// quotes/escapes paths containing whitespace or freedesktop reserved characters, plus escaping
/// literal `%` as `%%` so it is not interpreted as a desktop field code.
fn format_desktop_exec_arg(raw: &str) -> String {
    let needs_quoting = raw.is_empty()
        || raw.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '\\'
                        | '>'
                        | '<'
                        | '~'
                        | '|'
                        | '&'
                        | ';'
                        | '$'
                        | '*'
                        | '?'
                        | '#'
                        | '('
                        | ')'
                        | '`'
                )
        });
    if !needs_quoting {
        return raw.replace('%', "%%");
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Escapes a value according to the freedesktop Desktop Entry `string` type rules (`\\`, `\n`,
/// `\r`, `\t`, and leading space `\s`), so parsers like GLib `GKeyFile` decode the exact `Exec`
/// command string without rejecting command-layer escapes such as `\$` or `\"`.
fn escape_desktop_entry_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, ch) in raw.char_indices() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' ' if idx == 0 => out.push_str("\\s"),
            _ => out.push(ch),
        }
    }
    out
}
