//! Operating system integration behind capability-oriented facades.
//!
//! Consumers depend only on the public platform-neutral interfaces and factories in [`pasteboard`],
//! [`image`], [`desktop_entry`], [`hardware`], [`network_adapters`], [`network_profile`],
//! [`os_fs`], [`process`], and OS-specific security/environment helpers ([`keychain`], [`dpapi`],
//! [`windows_env`]). Concrete OS backend modules (`macos`, `windows`, `linux`) are crate-private
//! so upper layers never couple directly to platform internals.

pub mod desktop_entry;
#[cfg(windows)]
pub mod dpapi;
pub mod hardware;
pub mod image;
#[cfg(target_os = "macos")]
pub mod keychain;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub mod macos_login_item;
pub mod native_formats;
pub mod network_adapters;
pub mod network_profile;
pub mod os_fs;
pub mod packaging;
pub mod pasteboard;
pub mod process;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub mod windows_env;
#[cfg(windows)]
pub mod windows_startup_task;
