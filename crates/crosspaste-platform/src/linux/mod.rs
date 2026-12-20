//! Linux platform integration: pure-Rust image codecs, Wayland (`ext-data-control-v1` /
//! `zwlr-data-control-v1`) and X11 (`XFixes` + ICCCM) clipboard adapters, active application
//! detection, and freedesktop / `_NET_WM_ICON` icon extraction.

pub mod active_app;
pub mod app_icon;
pub mod html_decoder;
pub mod image;
pub mod mime;
pub mod pasteboard;
pub(crate) mod wayland;
pub mod wayland_toplevel;
pub(crate) mod x11;
