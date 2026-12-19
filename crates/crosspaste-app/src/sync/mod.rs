//! The sync engine: ports of `app/.../sync/*` in crosspaste-desktop.

mod file_pull_service;
pub mod file_push_service;
mod file_receive_destination;
pub mod files_index;
pub mod paste_pull_service;
pub mod paste_pull_trigger;
pub mod paste_receive;
pub mod paste_sync_queue;
pub mod paste_sync_service;
pub mod progress;
pub mod push_session_manager;
pub mod source_icon_pull;
pub mod sync_device_manager;
pub mod sync_event;
pub mod sync_handler;
pub mod sync_manager;
pub mod sync_polling_manager;
pub mod sync_resolver;

pub use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

#[cfg(test)]
pub(crate) mod test_support;
