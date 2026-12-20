//! Port of Kotlin `SyncInfoHeaderCodec`: a [`SyncInfo`] advertised in an HTTP header, as the
//! Base64 of its JSON so it survives as a single header value.
//!
//! The web client builds the same header with `btoa(JSON.stringify(syncInfo))`, so the
//! format must not change.

use crate::codec;
use crate::dto::sync::SyncInfo;
use crate::net::txt_record::DecodeError;

pub const HEADER: &str = "crosspaste-sync-info";

pub fn encode(sync_info: &SyncInfo) -> serde_json::Result<String> {
    Ok(codec::base64_encode(
        serde_json::to_string(sync_info)?.as_bytes(),
    ))
}

/// Kotlin `decodeOrThrow`; `decode`, which gives `null` on failure, is `.ok()` on this.
pub fn decode(encoded: &str) -> Result<SyncInfo, DecodeError> {
    let json = codec::base64_decode(encoded).map_err(DecodeError::Base64)?;
    serde_json::from_slice(&json).map_err(DecodeError::Json)
}
