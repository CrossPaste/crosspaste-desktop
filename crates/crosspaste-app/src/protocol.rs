//! Wire-protocol constants and pure limit helpers shared across transport, sync, pairing,
//! and paste subsystems without introducing cross-module cycles.

/// Kotlin `SyncApi.PAIRING_VERSION`. Kotlin falls back to 2 when its OpenSSL backend is
/// missing; the Rust SPAKE2 provider is always available.
pub const PAIRING_VERSION: i32 = 3;

/// Highest sync transport protocol version supported by this build (Protocol v4 TLS/mTLS).
pub const MAX_TRANSPORT_VERSION: i32 = 4;

/// Kotlin `FilePullService.CHUNK_SIZE`.
pub const CHUNK_SIZE: usize = 1024 * 1024;

/// HTTP header carrying relay-seen peer instance IDs to prevent relay loops.
pub const RELAY_SEEN_HEADER: &str = "x-relay-seen";

/// Kotlin `HEADER_APP_INSTANCE_ID`: identifies the caller on every request.
pub const HEADER_APP_INSTANCE_ID: &str = "appInstanceId";

/// The peer a request is meant for.
pub const HEADER_TARGET_APP_INSTANCE_ID: &str = "targetAppInstanceId";

/// Present (as `1`) when the request and response bodies are application-layer encrypted.
pub const HEADER_SECURE: &str = "secure";

/// Converts a configured non-file paste limit in MiB into bytes.
pub fn non_file_limit_bytes(mebibytes: i64) -> i64 {
    mebibytes.max(0).saturating_mul(1024 * 1024)
}
