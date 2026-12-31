//! Client-side implementation of the `crosspaste` CLI binary (1:1 port of Kotlin `:cli`),
//! interactive picker TUI, and direct/headless terminal entry points.

pub mod commands;
pub mod discovery;
pub mod format;
pub mod pick;
pub mod send_command;
pub mod terminal;
pub mod terminal_image;
pub mod token;
pub mod transport;

#[cfg(feature = "embedded-daemon")]
pub use crosspaste_app::cli::pin_display;
pub use crosspaste_cli_protocol::terminal_text;

pub use commands::run_from_args;
