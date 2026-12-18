//! CrossPaste desktop application services and in-process service host.
//!
//! Shared by the thin CLI/headless binary (`src/main.rs`) and native GUI presentation layers
//! (`crosspaste-ui-core` / `crosspaste-ffi`).

mod app_info_factory;
pub mod app_lock;
pub mod app_module;
pub mod app_startup;
pub mod bootstrap;
pub mod clean;
pub mod cli;
pub mod cli_client;
pub(crate) mod concurrency;
pub mod config;
pub mod device;
pub mod endpoint_info_factory;
pub mod mcp;
mod metadata;
pub mod net;
pub mod pair_command;
pub mod pairing;
pub mod paste;
pub mod paths;
pub mod persist;
pub mod pid_file;
pub mod pin_display;
pub mod platform_utils;
pub mod plugin;
pub mod ports;
pub mod protocol;
pub mod rendering;
pub mod routing;
pub mod secure;
mod secure_store;
pub mod send_command;
pub mod server;
pub mod service_host;
pub mod shortcut_keys;
pub mod storage_migration;
mod striped_mutex;
pub mod sync;
pub mod terminal_text;

pub use app_module::{AppModule, SyncStartupState};
pub use bootstrap::{Bootstrap, BootstrapError, SingleInstanceBootstrap};
pub use service_host::{LaunchMode, ServiceHost, ServiceHostError, ServiceHostOptions};
