//! Operating system integration. Each platform module exists only on the platform it wraps;
//! [`pasteboard`] is the interface they share.

pub mod desktop_entry;
#[cfg(windows)]
pub mod dpapi;
pub mod image;
#[cfg(target_os = "macos")]
pub mod keychain;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod network_profile;
pub mod pasteboard;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub mod windows_env;
