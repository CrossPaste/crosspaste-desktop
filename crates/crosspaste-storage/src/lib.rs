//! The CrossPaste database: the legacy Kotlin (SQLDelight) schema, its migrations, and the
//! DAOs. The schema must stay identical to Kotlin's until the Rust app has replaced the Kotlin
//! desktop for existing users (see `docs/REWRITE.md#design-decisions`).

pub mod cloud;
pub mod database;
pub mod paste;
pub mod path;
pub mod plugin;
pub mod schema;
pub mod secure;
pub mod sync;
pub mod task;

pub use database::{DB_NAME, Database, ReadConnection, WriteConnection};
pub use rusqlite::Error;
