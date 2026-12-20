//! Port of Kotlin `FileTransferResourceLimits`.
//!
//! Deliberately conservative in Kotlin: they bound the write amplification a single
//! authenticated request can cause.

/// The largest file chunk one request or response carries.
pub const MAX_CHUNK_SIZE: i64 = 16 * 1024 * 1024;
pub const MAX_CHUNK_COUNT: usize = 16_384;
pub const MAX_TREE_DEPTH: usize = 64;
pub const MAX_TREE_NODES: usize = 10_000;
pub const MAX_SINGLE_FILE_SIZE: u64 = 8 * 1024 * 1024 * 1024;
pub const MAX_TOTAL_SIZE: u64 = 8 * 1024 * 1024 * 1024;
pub const MAX_ICON_SIZE: i64 = 4 * 1024 * 1024;
pub const MAX_SESSION_TOKEN_LENGTH: usize = 512;
