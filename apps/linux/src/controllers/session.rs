//! Linux desktop session detection and capability probing.
//!
//! Per `docs/rewrite/ui-architecture.md`, Linux integration varies significantly across X11,
//! GNOME on Wayland, and KDE Plasma on Wayland. This module probes the active session so the
//! shell can choose safe fallbacks (normal GTK window, launcher entry, copy + manual paste)
//! and surface unavailable capabilities explicitly to the user.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
    X11,
    Unknown,
}

impl fmt::Display for DisplayServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wayland => write!(f, "Wayland"),
            Self::X11 => write!(f, "X11"),
            Self::Unknown => write!(f, "Unknown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopEnvironment {
    Gnome,
    KdePlasma,
    WlrootsLike(String),
    Other(String),
    Unknown,
}

impl fmt::Display for DesktopEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gnome => write!(f, "GNOME"),
            Self::KdePlasma => write!(f, "KDE Plasma"),
            Self::WlrootsLike(name) => write!(f, "{name}"),
            Self::Other(name) => write!(f, "{name}"),
            Self::Unknown => write!(f, "Unknown"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPlacementMode {
    /// Standard top-level GTK4 window (used on X11, GNOME Wayland, and prototype fallback).
    NormalWindow,
    /// Compositor supports wlr-layer-shell in principle; prototype still opens a normal window
    /// until layer-shell integration is validated.
    LayerShellCandidateFallbackNormal,
}

impl WindowPlacementMode {
    pub fn description(self) -> &'static str {
        match self {
            Self::NormalWindow => {
                "Normal GTK4 window (X11 bottom-docked via EWMH; standard window on compositors without edge positioning)"
            }
            Self::LayerShellCandidateFallbackNormal => {
                "Wayland zwlr-layer-shell-v1 edge-docked borderless surfaces (falls back to borderless CSD window if compositor lacks layer-shell)"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutSupport {
    /// Active X11 global key grabs via `x11rb` `GrabKey` (supports live updates and lock-mask
    /// normalization).
    X11GlobalGrab,
    /// KDE Plasma Wayland supports direct `org.kde.kglobalaccel` D-Bus global shortcuts with
    /// in-app editing (falling back to xdg-desktop-portal GlobalShortcuts or `--trigger`).
    KdeGlobalAccelOrPortal,
    /// Wayland session can integrate with xdg-desktop-portal GlobalShortcuts when available
    /// (or desktop custom shortcuts invoking `crosspaste-linux --trigger <action>`).
    PortalGlobalShortcutsCandidate,
    /// Unknown session; rely on desktop-environment custom shortcut or app launcher entry.
    LauncherOrManualOnly,
}

impl ShortcutSupport {
    pub fn description(self) -> &'static str {
        match self {
            Self::X11GlobalGrab => "X11 global key grabs (active for all configured shortcuts)",
            Self::KdeGlobalAccelOrPortal => {
                "KDE KGlobalAccel direct global shortcuts with live in-app editing (portal / --trigger fallback)"
            }
            Self::PortalGlobalShortcutsCandidate => {
                "xdg-desktop-portal GlobalShortcuts on supporting Wayland compositors (desktop shortcut --trigger fallback otherwise)"
            }
            Self::LauncherOrManualOnly => "App launcher or desktop-environment shortcut required",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySupport {
    /// Session typically provides a StatusNotifierItem host (e.g., KDE Plasma or X11 panel).
    StatusNotifierCandidate,
    /// GNOME Wayland has no built-in tray without AppIndicator; rely on normal window / launcher.
    RequiresExtensionOrLauncher,
    /// Unknown tray availability; fall back to normal window and app launcher entry.
    LauncherFallback,
}

impl TraySupport {
    pub fn description(self) -> &'static str {
        match self {
            Self::StatusNotifierCandidate => "StatusNotifierItem (SNI) system tray active",
            Self::RequiresExtensionOrLauncher => {
                "No built-in tray on GNOME without AppIndicator extension (use desktop launcher entry)"
            }
            Self::LauncherFallback => {
                "StatusNotifierItem tray with desktop launcher entry fallback"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundCaptureSupport {
    /// Background clipboard capture is active via native Wayland data-control or X11 XFixes.
    Available { description: &'static str },
    /// Background clipboard capture falls back to a limited bridge (for example XWayland on
    /// GNOME Wayland, which does not expose data-control).
    Limited { reason: &'static str },
    /// Background clipboard capture is unavailable (no X11/Wayland display server detected).
    Unavailable { reason: &'static str },
}

impl BackgroundCaptureSupport {
    pub fn is_available(self) -> bool {
        matches!(self, Self::Available { .. })
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Available { description } => description,
            Self::Limited { reason } | Self::Unavailable { reason } => reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteBackSupport {
    /// Restore focus via EWMH `_NET_ACTIVE_WINDOW` and synthesize the configured paste chord via XTEST.
    X11FocusRestoreAndXTest,
    /// Copy to clipboard (when available) and let the user press their paste shortcut manually.
    CopyAndManualPaste { reason: &'static str },
}

impl PasteBackSupport {
    pub fn reason(self) -> &'static str {
        match self {
            Self::X11FocusRestoreAndXTest => {
                "Automatic focus restore (_NET_ACTIVE_WINDOW) + XTEST synthetic paste (manual fallback when no target window)"
            }
            Self::CopyAndManualPaste { reason } => reason,
        }
    }
}

/// Snapshot of probed Linux session capabilities for the current process environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub display_server: DisplayServer,
    pub desktop_environment: DesktopEnvironment,
    pub window_placement: WindowPlacementMode,
    pub shortcuts: ShortcutSupport,
    pub tray: TraySupport,
    pub background_capture: BackgroundCaptureSupport,
    pub paste_back: PasteBackSupport,
}

impl SessionCapabilities {
    /// Probes capabilities from the current process environment.
    pub fn probe_current() -> Self {
        let mut env = BTreeMap::new();
        for key in [
            "XDG_SESSION_TYPE",
            "WAYLAND_DISPLAY",
            "DISPLAY",
            "XDG_CURRENT_DESKTOP",
            "DESKTOP_SESSION",
        ] {
            if let Ok(value) = std::env::var(key) {
                env.insert(key.to_owned(), value);
            }
        }
        Self::probe_from_env(|key| env.get(key).map(String::as_str))
    }

    /// Deterministic probe over an injected environment lookup function (used by unit tests).
    pub fn probe_from_env<'a, F>(get_env: F) -> Self
    where
        F: Fn(&str) -> Option<&'a str>,
    {
        let display_server = detect_display_server(&get_env);
        let desktop_environment = detect_desktop_environment(&get_env);

        let window_placement = match (display_server, &desktop_environment) {
            (DisplayServer::Wayland, DesktopEnvironment::KdePlasma)
            | (DisplayServer::Wayland, DesktopEnvironment::WlrootsLike(_)) => {
                WindowPlacementMode::LayerShellCandidateFallbackNormal
            }
            _ => WindowPlacementMode::NormalWindow,
        };

        let shortcuts = match (display_server, &desktop_environment) {
            (DisplayServer::X11, _) => ShortcutSupport::X11GlobalGrab,
            (DisplayServer::Wayland, DesktopEnvironment::KdePlasma) => {
                ShortcutSupport::KdeGlobalAccelOrPortal
            }
            (DisplayServer::Wayland, _) => ShortcutSupport::PortalGlobalShortcutsCandidate,
            (DisplayServer::Unknown, _) => ShortcutSupport::LauncherOrManualOnly,
        };

        let tray = match &desktop_environment {
            DesktopEnvironment::Gnome => TraySupport::RequiresExtensionOrLauncher,
            DesktopEnvironment::KdePlasma => TraySupport::StatusNotifierCandidate,
            _ if display_server == DisplayServer::X11 => TraySupport::StatusNotifierCandidate,
            _ => TraySupport::LauncherFallback,
        };

        let has_x11_display = non_empty(get_env("DISPLAY")).is_some();
        let background_capture = match (display_server, &desktop_environment) {
            (DisplayServer::Wayland, DesktopEnvironment::Gnome) if has_x11_display => {
                BackgroundCaptureSupport::Limited {
                    reason: "GNOME Wayland lacks data-control; using XWayland X11 clipboard fallback (some native Wayland copies may not be captured)",
                }
            }
            (DisplayServer::Wayland, DesktopEnvironment::Gnome) => {
                BackgroundCaptureSupport::Unavailable {
                    reason: "Background clipboard capture is unavailable on GNOME Wayland without XWayland (compositor does not expose data-control)",
                }
            }
            (DisplayServer::Wayland, DesktopEnvironment::KdePlasma) => {
                BackgroundCaptureSupport::Available {
                    description: "Wayland data-control (ext-data-control-v1 / zwlr-data-control-v1) with X11 fallback",
                }
            }
            (DisplayServer::Wayland, DesktopEnvironment::WlrootsLike(_)) => {
                BackgroundCaptureSupport::Available {
                    description: "Wayland data-control (ext-data-control-v1 / zwlr-data-control-v1) with X11 fallback",
                }
            }
            (DisplayServer::Wayland, _) => BackgroundCaptureSupport::Limited {
                reason: "Wayland clipboard capture requires compositor support for ext-data-control-v1 / zwlr-data-control-v1 (falls back to XWayland X11 when available)",
            },
            (DisplayServer::X11, _) => BackgroundCaptureSupport::Available {
                description: "X11 XFixes + ICCCM clipboard monitoring",
            },
            (DisplayServer::Unknown, _) => BackgroundCaptureSupport::Unavailable {
                reason: "Background clipboard capture is unavailable (no X11/Wayland session detected)",
            },
        };

        let paste_back = match display_server {
            DisplayServer::Wayland => PasteBackSupport::CopyAndManualPaste {
                reason: "Automatic paste via xdg-desktop-portal RemoteDesktop (native Wayland) or XTEST (XWayland), with manual Ctrl+V fallback",
            },
            DisplayServer::X11 => PasteBackSupport::X11FocusRestoreAndXTest,
            DisplayServer::Unknown => PasteBackSupport::CopyAndManualPaste {
                reason: "Manual Ctrl+V paste required (display server unknown)",
            },
        };

        Self {
            display_server,
            desktop_environment,
            window_placement,
            shortcuts,
            tray,
            background_capture,
            paste_back,
        }
    }

    /// Short one-line badge for the window header.
    pub fn short_badge(&self) -> String {
        format!("{} · {}", self.display_server, self.desktop_environment)
    }

    /// Multi-line human-readable report for `--probe-session`.
    pub fn format_report(&self) -> String {
        format!(
            "CrossPaste Linux Session Probe\n\
             - Display server:      {}\n\
             - Desktop environment: {}\n\
             - Window placement:    {}\n\
             - Global shortcuts:    {}\n\
             - System tray:         {}\n\
             - Background capture:  {}\n\
             - Paste back:          {}",
            self.display_server,
            self.desktop_environment,
            self.window_placement.description(),
            self.shortcuts.description(),
            self.tray.description(),
            self.background_capture.reason(),
            self.paste_back.reason(),
        )
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn detect_display_server<'a, F>(get_env: &F) -> DisplayServer
where
    F: Fn(&str) -> Option<&'a str>,
{
    if let Some(session_type) = non_empty(get_env("XDG_SESSION_TYPE")) {
        match session_type.to_ascii_lowercase().as_str() {
            "wayland" => return DisplayServer::Wayland,
            "x11" => return DisplayServer::X11,
            _ => {}
        }
    }
    if non_empty(get_env("WAYLAND_DISPLAY")).is_some() {
        return DisplayServer::Wayland;
    }
    if non_empty(get_env("DISPLAY")).is_some() {
        return DisplayServer::X11;
    }
    DisplayServer::Unknown
}

fn detect_desktop_environment<'a, F>(get_env: &F) -> DesktopEnvironment
where
    F: Fn(&str) -> Option<&'a str>,
{
    let raw =
        non_empty(get_env("XDG_CURRENT_DESKTOP")).or_else(|| non_empty(get_env("DESKTOP_SESSION")));
    let Some(raw) = raw else {
        return DesktopEnvironment::Unknown;
    };

    for token in raw.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = token.to_ascii_lowercase();
        if lower.contains("gnome") || lower.contains("ubuntu") {
            return DesktopEnvironment::Gnome;
        }
        if lower.contains("kde") || lower.contains("plasma") {
            return DesktopEnvironment::KdePlasma;
        }
        if matches!(
            lower.as_str(),
            "sway" | "hyprland" | "river" | "wayfire" | "niri" | "labwc"
        ) {
            return DesktopEnvironment::WlrootsLike(token.to_owned());
        }
    }

    DesktopEnvironment::Other(raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(pairs: &[(&str, &str)]) -> SessionCapabilities {
        SessionCapabilities::probe_from_env(|key| {
            pairs.iter().find_map(|(k, v)| (*k == key).then_some(*v))
        })
    }

    #[test]
    fn detects_gnome_on_wayland() {
        let caps = probe(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]);
        assert_eq!(caps.display_server, DisplayServer::Wayland);
        assert_eq!(caps.desktop_environment, DesktopEnvironment::Gnome);
        assert_eq!(caps.window_placement, WindowPlacementMode::NormalWindow);
        assert_eq!(caps.tray, TraySupport::RequiresExtensionOrLauncher);
        assert_eq!(
            caps.shortcuts,
            ShortcutSupport::PortalGlobalShortcutsCandidate
        );
        assert!(!caps.background_capture.is_available());
    }

    #[test]
    fn detects_kde_plasma_on_wayland() {
        let caps = probe(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_CURRENT_DESKTOP", "KDE"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]);
        assert_eq!(caps.display_server, DisplayServer::Wayland);
        assert_eq!(caps.desktop_environment, DesktopEnvironment::KdePlasma);
        assert_eq!(
            caps.window_placement,
            WindowPlacementMode::LayerShellCandidateFallbackNormal
        );
        assert_eq!(caps.tray, TraySupport::StatusNotifierCandidate);
        assert_eq!(caps.shortcuts, ShortcutSupport::KdeGlobalAccelOrPortal);
        assert!(caps.background_capture.is_available());
    }

    #[test]
    fn detects_gnome_wayland_with_xwayland_as_limited() {
        let caps = probe(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0"),
        ]);
        assert!(matches!(
            caps.background_capture,
            BackgroundCaptureSupport::Limited { .. }
        ));
        assert!(!caps.background_capture.is_available());
    }

    #[test]
    fn detects_x11_session_and_fallback_when_session_type_missing() {
        let caps = probe(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "XFCE")]);
        assert_eq!(caps.display_server, DisplayServer::X11);
        assert_eq!(
            caps.desktop_environment,
            DesktopEnvironment::Other("XFCE".into())
        );
        assert_eq!(caps.window_placement, WindowPlacementMode::NormalWindow);
        assert_eq!(caps.shortcuts, ShortcutSupport::X11GlobalGrab);
        assert_eq!(caps.tray, TraySupport::StatusNotifierCandidate);
        assert_eq!(caps.paste_back, PasteBackSupport::X11FocusRestoreAndXTest);
        assert!(caps.background_capture.is_available());
    }

    #[test]
    fn report_includes_all_five_probed_areas() {
        let caps = probe(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_CURRENT_DESKTOP", "GNOME"),
        ]);
        let report = caps.format_report();
        assert!(report.contains("Window placement:"));
        assert!(report.contains("Global shortcuts:"));
        assert!(report.contains("System tray:"));
        assert!(report.contains("Background capture:"));
        assert!(report.contains("Paste back:"));
    }
}
