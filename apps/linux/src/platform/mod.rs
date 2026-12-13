//! L3 Linux OS-specific platform adapters (X11, Wayland, KDE, XDG portals, network, OCR, audio).

pub mod kde_shortcuts;
pub mod network_monitor;
pub mod ocr;
pub mod portal_settings;
pub mod sound;
pub mod wayland_layer_shell;
pub mod wayland_portal;
pub mod wayland_shortcuts;
pub mod x11_hotkeys;
pub mod x11_window;
