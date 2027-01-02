//! Base64 and content-hash codecs matching the Kotlin `CodecsUtils`.

pub mod murmur3;

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// Seed of the CrossPaste content hash (`CROSS_PASTE_SEED`).
pub const CROSSPASTE_SEED: u32 = 13_043_025;

/// Kotlin desktop `FileUtils.fileBufferSize`: how much of a file one read takes.
const FILE_BUFFER_SIZE: usize = 8192 * 10;

pub fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    STANDARD.decode(text)
}

/// Content hash: MurmurHash3 x64 128 with the CrossPaste seed, rendered as 32 lowercase
/// hex chars (each half little-endian). Empty input hashes to the empty string.
pub fn hash(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let (h1, h2) = murmur3::hash128_x64(bytes, CROSSPASTE_SEED);
    hex128(h1, h2)
}

/// Kotlin `FileUtils.getFileHash` (`CodecsUtils.hash(path)`): the content hash of a file, read
/// in pieces. Unlike [`hash`], an empty file hashes to its MurmurHash3, not the empty string.
pub fn hash_file(path: &Path) -> io::Result<String> {
    hash_reader(File::open(path)?)
}

/// [`hash_file`] of whatever `reader` yields.
pub fn hash_reader(mut reader: impl Read) -> io::Result<String> {
    let mut streaming = murmur3::StreamingMurmurHash3::new(CROSSPASTE_SEED);
    let mut buffer = vec![0; FILE_BUFFER_SIZE];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => streaming.update(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let (h1, h2) = streaming.finish();
    Ok(hex128(h1, h2))
}

/// Bounded variant of [`hash_reader`]: hashes bytes from `reader` until EOF, failing with
/// [`io::ErrorKind::InvalidData`] as soon as more than `max_bytes` bytes are read.
/// Returns `(bytes_read, hash)`.
pub fn hash_reader_bounded(mut reader: impl Read, max_bytes: u64) -> io::Result<(u64, String)> {
    let mut streaming = murmur3::StreamingMurmurHash3::new(CROSSPASTE_SEED);
    let mut buffer = vec![0; FILE_BUFFER_SIZE];
    let mut total_read = 0u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let next = total_read.saturating_add(read as u64);
                if next > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("File exceeds maximum allowed size of {max_bytes} bytes"),
                    ));
                }
                streaming.update(&buffer[..read]);
                total_read = next;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let (h1, h2) = streaming.finish();
    Ok((total_read, hex128(h1, h2)))
}

/// Kotlin `appendHex(h1)` then `appendHex(h2)`: each half's bytes little-endian, lowercase.
fn hex128(h1: u64, h2: u64) -> String {
    let mut out = String::with_capacity(32);
    for byte in h1.to_le_bytes().iter().chain(h2.to_le_bytes().iter()) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn hash_str(text: &str) -> String {
    hash(text.as_bytes())
}

/// Hash of the UTF-8 concatenation of `parts` (`CodecsUtils.hashByArray`).
pub fn hash_strings<S: AsRef<str>>(parts: &[S]) -> String {
    match parts {
        [] => String::new(),
        [single] => hash_str(single.as_ref()),
        _ => hash(
            parts
                .iter()
                .map(|p| p.as_ref())
                .collect::<String>()
                .as_bytes(),
        ),
    }
}

/// Serde adapter for `ByteArray` fields encoded with `Base64ByteArraySerializer`.
pub mod base64_bytes {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::base64_encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        super::base64_decode(&text).map_err(D::Error::custom)
    }
}

/// Serde adapter for nullable `ByteArray?` fields encoded with `Base64ByteArraySerializer`.
pub mod base64_bytes_opt {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => serializer.serialize_str(&super::base64_encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| super::base64_decode(&text).map_err(D::Error::custom))
            .transpose()
    }
}
