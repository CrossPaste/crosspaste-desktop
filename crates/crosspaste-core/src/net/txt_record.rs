//! mDNS TXT record encoding: JSON, Base64'd, split into chunks keyed "0", "1", ...

use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};

use crate::codec;

pub const DEFAULT_CHUNK_SIZE: usize = 128;

pub fn encode<T: Serialize>(
    value: &T,
    chunk_size: usize,
) -> serde_json::Result<IndexMap<String, String>> {
    let encoded = codec::base64_encode(serde_json::to_string(value)?.as_bytes());
    // Base64 output is ASCII, so byte chunks are char chunks.
    Ok(encoded
        .as_bytes()
        .chunks(chunk_size)
        .enumerate()
        .map(|(i, chunk)| (i.to_string(), String::from_utf8_lossy(chunk).into_owned()))
        .collect())
}

#[derive(Debug)]
pub enum DecodeError {
    Base64(base64::DecodeError),
    Json(serde_json::Error),
}

/// Reassembles chunks in numeric key order (non-numeric keys sort as 0).
pub fn decode<T: DeserializeOwned>(dict: &IndexMap<String, Vec<u8>>) -> Result<T, DecodeError> {
    let mut entries: Vec<_> = dict.iter().collect();
    entries.sort_by_key(|(key, _)| key.parse::<i32>().unwrap_or(0));
    let encoded: String = entries
        .iter()
        .map(|(_, value)| String::from_utf8_lossy(value))
        .collect();
    let json = codec::base64_decode(&encoded).map_err(DecodeError::Base64)?;
    serde_json::from_slice(&json).map_err(DecodeError::Json)
}
