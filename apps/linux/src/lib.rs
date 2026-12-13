//! Native GTK4 desktop shell for CrossPaste on Linux.
//!
//! Only depends on `crosspaste-ui-core` among CrossPaste workspace crates, enforcing the same
//! query/command/subscription boundary as the macOS and Windows shells.

pub mod card_helpers;
pub mod color;
pub mod controllers;
pub mod crosspaste_glyph;
pub mod icons;
pub mod layout_metrics;
pub mod mailbox;
pub mod main_window_model;
pub mod platform;
pub mod search_keys;
pub mod source_icon_cropper;
pub mod stores;
pub mod ui;
