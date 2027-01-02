//! Thin UniFFI bridge over `crosspaste-ui-core` for native foreign shells (Swift on macOS,
//! C# on Windows).
//!
//! Organized by presentation domain so each slice evolves independently while re-exporting a
//! flat public UniFFI surface from the crate root.

uniffi::setup_scaffolding!();

mod account;
mod card_display;
mod devices;
mod direct_cli;
mod editor;
mod error;
mod extensions;
mod glyph;
mod history;
mod history_window;
mod host;
mod i18n;
mod layout;
mod logging;
mod notifications;
mod plugins;
mod search_navigation;
mod settings;
mod share;
mod shortcuts;
mod storage;
mod theme;
mod updates;

pub use account::*;
pub use card_display::*;
pub use devices::*;
pub use direct_cli::*;
pub use editor::*;
pub use error::*;
pub use extensions::*;
pub use glyph::*;
pub use history::*;
pub use history_window::*;
pub use host::*;
pub use i18n::*;
pub use layout::*;
pub use logging::*;
pub use notifications::*;
pub use plugins::*;
pub use search_navigation::*;
pub use settings::*;
pub use share::*;
pub use shortcuts::*;
pub use storage::*;
pub use theme::*;
pub use updates::*;

#[cfg(test)]
mod tests;
