//! Client-side implementation of the `crosspaste` CLI binary (1:1 port of Kotlin `:cli`),
//! interactive picker TUI, and direct/headless terminal entry points.

pub mod commands;
pub mod discovery;
pub mod format;
pub mod pair_command;
pub mod pick;
pub mod pin_display;
pub mod send_command;
pub mod terminal;
pub mod terminal_image;
pub mod terminal_text;
pub mod token;
pub mod transport;

pub use commands::run_from_args;
