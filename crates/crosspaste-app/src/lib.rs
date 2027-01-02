//! CrossPaste desktop application services and in-process service host.
//!
//! Shared by the `crosspaste-cli` binary crate (`crosspaste`) and native GUI presentation layers
//! (`crosspaste-ui-core` / `crosspaste-ffi`).

#![forbid(unsafe_code)]

pub mod account;
mod app_info_factory;
pub mod app_lock;
pub mod app_module;
pub mod app_startup;
pub mod bootstrap;
pub mod clean;
pub mod cli;
pub(crate) mod concurrency;
pub mod config;
pub mod device;
pub mod endpoint_info_factory;
pub mod logging;
pub use crosspaste_mcp as mcp;
mod mcp_bridge;
mod metadata;
pub mod native_messaging;
pub mod net;
pub mod pairing;
pub mod paste;
pub mod paths;
pub mod persist;
pub mod pid_file;
pub mod platform_utils;
pub use crosspaste_plugin as plugin;
pub mod ports;
pub mod protocol;
pub mod rendering;
pub mod routing;
pub mod secure;
mod secure_store;
pub mod server;
pub mod service_host;
pub mod shortcut_keys;
pub mod state;
pub mod storage_migration;
mod striped_mutex;
pub mod sync;

pub use app_module::{AppModule, SyncStartupState};
pub use bootstrap::{Bootstrap, BootstrapError, SingleInstanceBootstrap};
pub use service_host::{LaunchMode, ServiceHost, ServiceHostError, ServiceHostOptions};
