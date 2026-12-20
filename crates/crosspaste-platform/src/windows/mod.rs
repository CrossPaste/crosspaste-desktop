//! Windows platform integration: WIC image codecs, Win32 clipboard capture/writing with
//! real-time `WM_CLIPBOARDUPDATE` notifications, active application detection, and icon
//! extraction.

pub(crate) mod app_icon;
pub mod cf_html;
pub(crate) mod com;
pub mod dib;
pub mod image;
pub(crate) mod network_profile;
pub mod pasteboard;
pub(crate) mod process;
