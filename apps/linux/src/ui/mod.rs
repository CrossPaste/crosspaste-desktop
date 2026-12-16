//! L4 GTK4 native UI views and window shells for Linux.
//!
//! Boundary invariant (`docs/rewrite/ui-patterns.md`):
//! - Views consume state from L2 GTK-free stores (`crate::stores::*`) and never call
//!   `AppHost::subscribe_*` directly.

pub mod animated_logo;
pub mod bubble_editor;
pub mod color_picker;
pub mod detail_dialog;
pub mod icons;
pub mod main_window;
pub mod media_cache;
pub mod memory;
pub mod paste_panel;
pub mod search;
pub mod theme_css;
pub mod tray;

pub use search::run;
