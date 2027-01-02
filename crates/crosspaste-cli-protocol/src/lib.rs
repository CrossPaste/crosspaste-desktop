//! Lightweight wire DTOs, endpoint discovery structs, and pure CLI helpers shared between
//! `crosspaste-app` (server side) and `crosspaste-cli` (thin client side).
//!
//! Keep this crate free of heavy runtime, crypto, database, HTML, or ICU dependencies so desktop
//! builds can ship a thin `crosspaste` CLI binary without duplicating `crosspaste-app`.

pub mod api;
pub mod config_keys;
pub mod endpoint;
pub mod image;
pub mod linux_exec;
pub mod manual_add;
pub mod native_messaging;
pub mod paths;
pub mod terminal_text;
pub mod time;
