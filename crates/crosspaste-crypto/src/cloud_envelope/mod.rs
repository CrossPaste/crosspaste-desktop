//! Cross-platform client-side encryption for CrossPaste Cloud (`CloudEnvelope` v1/v2).
//!
//! Byte-for-byte compatible with Android (JDK AES-256-GCM) and iOS (OpenSSL 3 AES-256-GCM),
//! verified against `tests/fixtures/cloud-envelope-vectors.json`:
//!
//! - **Canonical base AAD** ([`build_base_aad`]):
//!   `"crosspaste-cloud-envelope-v1" || 0x00 || len32be(accountId) || accountId || len32be(itemId) || itemId || int32be(blobIdx)`
//!   where `accountId` and `itemId` are UTF-8 encoded and `len32be` counts UTF-8 bytes.
//!
//! - **Envelope v1** (metadata & inline payload, `blobIdx = -1`, single-shot AES-256-GCM):
//!   `0x01 (1B) || nonce (12B) || ciphertext || tag (16B)`
//!
//! - **Envelope v2** (R2 blobs, `blobIdx >= 0`, streaming chunked AES-256-GCM, `O(chunkSize)` RAM):
//!   - Header (13B): `0x02 (1B) || chunkSize (4B u32be) || noncePrefix (8B)`
//!   - Chunk `k` (`k = 0, 1, ...`):
//!     - `nonce (12B) = noncePrefix (8B) || u32be(k)`
//!     - `chunkAAD = baseAAD(accountId, itemId, blobIdx) || u32be(k) || u8(isFinal)`
//!     - Output: `ciphertext (plainChunkLen B) || tag (16B)`
//!   - Canonical framing:
//!     - 0-byte blob emits 1 chunk (`k = 0`, `plainChunkLen = 0`, `isFinal = 1`, 29B total).
//!     - Non-empty blob emits `ceil(len / chunkSize)` chunks; non-final chunks have exact length
//!       `chunkSize` (`isFinal = 0`), final chunk has `1..=chunkSize` bytes (`isFinal = 1`, no
//!       empty trailing chunk on exact multiples of `chunkSize`).

pub mod payload;

use std::fmt;
use std::io::{self, Read, Write};

use aes_gcm::aead::inout::InOutBuf;
use aes_gcm::aead::{AeadInOut, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce, Tag};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub use payload::{
    CloudBlobDescriptor, CloudBlobKind, CloudItemPayloadV1, CloudLargePayloadBodyV1,
};

pub const AAD_DOMAIN: &str = "crosspaste-cloud-envelope-v1";
pub const ALGORITHM: &str = "AES-256-GCM";

pub const KEY_SIZE_BYTES: usize = 32;
pub const NONCE_SIZE_BYTES: usize = 12;
pub const TAG_SIZE_BYTES: usize = 16;

pub const VERSION_V1: u8 = 0x01;
pub const V1_OVERHEAD_BYTES: usize = 1 + NONCE_SIZE_BYTES + TAG_SIZE_BYTES;
pub const INLINE_BLOB_IDX: i32 = -1;
pub const MAX_INLINE_CIPHER_BYTES: usize = 64 * 1024;
pub const MAX_THUMBNAIL_BYTES: usize = 40 * 1024;

pub const VERSION_V2: u8 = 0x02;
pub const V2_NONCE_PREFIX_SIZE_BYTES: usize = 8;
pub const V2_HEADER_SIZE_BYTES: usize = 1 + 4 + V2_NONCE_PREFIX_SIZE_BYTES;
pub const DEFAULT_CHUNK_SIZE_BYTES: u32 = 4 * 1024 * 1024;
pub const MIN_CHUNK_SIZE_BYTES: u32 = 1;
pub const MAX_CHUNK_SIZE_BYTES: u32 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudEnvelopeErrorReason {
    InvalidKey,
    InvalidInput,
    UnsupportedVersion,
    TruncatedData,
    InvalidChunkSize,
    AuthenticationFailed,
    InvalidPayload,
    Sha256Mismatch,
    ChunkLimitExceeded,
    Io,
}

#[derive(Debug)]
pub struct CloudEnvelopeError {
    pub reason: CloudEnvelopeErrorReason,
    pub message: String,
    source: Option<io::Error>,
}

impl CloudEnvelopeError {
    pub fn new(reason: CloudEnvelopeErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            source: None,
        }
    }

    fn io(err: io::Error) -> Self {
        Self {
            reason: CloudEnvelopeErrorReason::Io,
            message: format!("CloudEnvelope I/O error: {err}"),
            source: Some(err),
        }
    }
}

impl fmt::Display for CloudEnvelopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CloudEnvelopeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

/// Parsed 13-byte header of a `CloudEnvelope` v2 streaming blob envelope:
/// `0x02 (1B) || chunkSize (4B u32be) || noncePrefix (8B)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudEnvelopeV2Header {
    pub chunk_size: u32,
    pub nonce_prefix: [u8; V2_NONCE_PREFIX_SIZE_BYTES],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudBlobEncryptResult {
    pub plaintext_bytes: u64,
    pub ciphertext_bytes: u64,
    pub chunk_count: u64,
    pub chunk_size: u32,
    pub plaintext_sha256_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudBlobDecryptResult {
    pub plaintext_bytes: u64,
    pub ciphertext_bytes: u64,
    pub chunk_count: u64,
    pub chunk_size: u32,
    pub plaintext_sha256_hex: String,
}

/// Chunk-aligned resume checkpoint for a streaming `CloudEnvelope` v2 download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudBlobDownloadCheckpoint {
    pub header: CloudEnvelopeV2Header,
    pub completed_chunks: u64,
    pub plaintext_bytes_written: u64,
    pub ciphertext_bytes_consumed: u64,
}

/// Optional parameters for streaming `CloudEnvelope` v2 decryption.
#[derive(Default)]
pub struct DecryptBlobV2Options<'a> {
    pub expected_plaintext_sha256_hex: Option<&'a str>,
    pub expected_plaintext_bytes: Option<u64>,
    pub on_chunk_verified: Option<&'a mut dyn FnMut(CloudBlobDownloadCheckpoint)>,
    pub on_progress: Option<&'a mut dyn FnMut(u64, u64)>,
}

/// Builds the canonical base AAD byte sequence:
/// `"crosspaste-cloud-envelope-v1" || 0x00 || len32be(accountId) || accountId || len32be(itemId) || itemId || int32be(blobIdx)`.
pub fn build_base_aad(
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
) -> Result<Vec<u8>, CloudEnvelopeError> {
    if account_id.is_empty() {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            "accountId must not be empty",
        ));
    }
    if item_id.is_empty() {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            "itemId must not be empty",
        ));
    }
    if blob_idx < INLINE_BLOB_IDX {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!("blobIdx must be >= {INLINE_BLOB_IDX}, got {blob_idx}"),
        ));
    }

    let account_bytes = account_id.as_bytes();
    let item_bytes = item_id.as_bytes();
    let account_len = u32::try_from(account_bytes.len()).map_err(|_| {
        CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            "accountId UTF-8 byte length exceeds u32::MAX",
        )
    })?;
    let item_len = u32::try_from(item_bytes.len()).map_err(|_| {
        CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            "itemId UTF-8 byte length exceeds u32::MAX",
        )
    })?;

    let domain = AAD_DOMAIN.as_bytes();
    let mut out =
        Vec::with_capacity(domain.len() + 1 + 4 + account_bytes.len() + 4 + item_bytes.len() + 4);
    out.extend_from_slice(domain);
    out.push(0x00);
    out.extend_from_slice(&account_len.to_be_bytes());
    out.extend_from_slice(account_bytes);
    out.extend_from_slice(&item_len.to_be_bytes());
    out.extend_from_slice(item_bytes);
    out.extend_from_slice(&blob_idx.to_be_bytes());
    Ok(out)
}

/// Builds the 12-byte GCM nonce for v2 chunk `chunk_index`: `noncePrefix (8B) || u32be(chunk_index)`.
pub fn build_v2_chunk_nonce(
    nonce_prefix: &[u8],
    chunk_index: u32,
) -> Result<[u8; NONCE_SIZE_BYTES], CloudEnvelopeError> {
    if nonce_prefix.len() != V2_NONCE_PREFIX_SIZE_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!(
                "noncePrefix must be {V2_NONCE_PREFIX_SIZE_BYTES} bytes, got {}",
                nonce_prefix.len()
            ),
        ));
    }
    let mut nonce = [0u8; NONCE_SIZE_BYTES];
    nonce[..V2_NONCE_PREFIX_SIZE_BYTES].copy_from_slice(nonce_prefix);
    nonce[V2_NONCE_PREFIX_SIZE_BYTES..].copy_from_slice(&chunk_index.to_be_bytes());
    Ok(nonce)
}

/// Builds the per-chunk AAD for v2 chunk `chunk_index`: `baseAad || u32be(chunk_index) || u8(is_final)`.
pub fn build_v2_chunk_aad(base_aad: &[u8], chunk_index: u32, is_final: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(base_aad.len() + 5);
    aad.extend_from_slice(base_aad);
    aad.extend_from_slice(&chunk_index.to_be_bytes());
    aad.push(u8::from(is_final));
    aad
}

/// Encodes the 13-byte v2 streaming header: `0x02 || u32be(chunk_size) || noncePrefix (8B)`.
pub fn encode_v2_header(
    chunk_size: u32,
    nonce_prefix: &[u8],
) -> Result<[u8; V2_HEADER_SIZE_BYTES], CloudEnvelopeError> {
    validate_chunk_size(chunk_size)?;
    if nonce_prefix.len() != V2_NONCE_PREFIX_SIZE_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!(
                "noncePrefix must be {V2_NONCE_PREFIX_SIZE_BYTES} bytes, got {}",
                nonce_prefix.len()
            ),
        ));
    }
    let mut header = [0u8; V2_HEADER_SIZE_BYTES];
    header[0] = VERSION_V2;
    header[1..5].copy_from_slice(&chunk_size.to_be_bytes());
    header[5..V2_HEADER_SIZE_BYTES].copy_from_slice(nonce_prefix);
    Ok(header)
}

/// Parses and validates a 13-byte v2 streaming header.
pub fn decode_v2_header(header_bytes: &[u8]) -> Result<CloudEnvelopeV2Header, CloudEnvelopeError> {
    if header_bytes.len() < V2_HEADER_SIZE_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::TruncatedData,
            format!(
                "CloudEnvelope v2 header truncated: expected {V2_HEADER_SIZE_BYTES} bytes, got {}",
                header_bytes.len()
            ),
        ));
    }
    if header_bytes[0] != VERSION_V2 {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::UnsupportedVersion,
            format!(
                "unsupported CloudEnvelope v2 version byte: 0x{:02x}",
                header_bytes[0]
            ),
        ));
    }
    let chunk_size = u32::from_be_bytes([
        header_bytes[1],
        header_bytes[2],
        header_bytes[3],
        header_bytes[4],
    ]);
    validate_chunk_size(chunk_size)?;
    let mut nonce_prefix = [0u8; V2_NONCE_PREFIX_SIZE_BYTES];
    nonce_prefix.copy_from_slice(&header_bytes[5..V2_HEADER_SIZE_BYTES]);
    Ok(CloudEnvelopeV2Header {
        chunk_size,
        nonce_prefix,
    })
}

/// Computes the exact encrypted wire length (in bytes) of a v2 streaming blob for
/// `plaintext_bytes` and `chunk_size`, allowing callers to supply exact HTTP `Content-Length`
/// headers before streaming into R2.
pub fn compute_encrypted_blob_size(
    plaintext_bytes: u64,
    chunk_size: u32,
) -> Result<u64, CloudEnvelopeError> {
    validate_chunk_size(chunk_size)?;
    if plaintext_bytes == 0 {
        return Ok(V2_HEADER_SIZE_BYTES as u64 + TAG_SIZE_BYTES as u64);
    }
    let chunk_size_u64 = u64::from(chunk_size);
    let chunk_count = (plaintext_bytes - 1) / chunk_size_u64 + 1;
    let max_chunks = u64::from(u32::MAX) + 1;
    if chunk_count > max_chunks {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::ChunkLimitExceeded,
            format!(
                "plaintext size {plaintext_bytes} exceeds u32 chunk limit for chunkSize={chunk_size}"
            ),
        ));
    }
    let tag_overhead = chunk_count
        .checked_mul(TAG_SIZE_BYTES as u64)
        .ok_or_else(|| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                "encrypted blob size overflow",
            )
        })?;
    (V2_HEADER_SIZE_BYTES as u64)
        .checked_add(plaintext_bytes)
        .and_then(|v| v.checked_add(tag_overhead))
        .ok_or_else(|| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                "encrypted blob size overflow",
            )
        })
}

/// Encrypts `plaintext` as a `CloudEnvelope` v1 envelope (`blobIdx = -1` for inline payloads)
/// using a fresh OS-random 12-byte nonce.
pub fn encrypt_v1(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    plaintext: &[u8],
    blob_idx: i32,
) -> Result<Vec<u8>, CloudEnvelopeError> {
    let mut nonce = [0u8; NONCE_SIZE_BYTES];
    getrandom::fill(&mut nonce).expect("system random source is available");
    encrypt_v1_with_nonce(key, account_id, item_id, plaintext, &nonce, blob_idx)
}

/// Deterministic v1 encryption with caller-provided 12-byte nonce (used by golden vector tests).
pub fn encrypt_v1_with_nonce(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    plaintext: &[u8],
    nonce: &[u8],
    blob_idx: i32,
) -> Result<Vec<u8>, CloudEnvelopeError> {
    let cipher = create_cipher(key)?;
    if nonce.len() != NONCE_SIZE_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!(
                "nonce must be {NONCE_SIZE_BYTES} bytes, got {}",
                nonce.len()
            ),
        ));
    }
    let aad = build_base_aad(account_id, item_id, blob_idx)?;
    let nonce_arr = Nonce::try_from(nonce).expect("12-byte nonce");

    let mut out = Vec::with_capacity(V1_OVERHEAD_BYTES + plaintext.len());
    out.push(VERSION_V1);
    out.extend_from_slice(nonce);
    let ct_start = out.len();
    out.extend_from_slice(plaintext);
    let tag = cipher
        .encrypt_inout_detached(&nonce_arr, &aad, InOutBuf::from(&mut out[ct_start..]))
        .map_err(|_| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::AuthenticationFailed,
                "CloudEnvelope v1 encryption failed",
            )
        })?;
    out.extend_from_slice(tag.as_slice());
    Ok(out)
}

/// Decrypts and authenticates a `CloudEnvelope` v1 envelope.
pub fn decrypt_v1(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    envelope: &[u8],
    blob_idx: i32,
) -> Result<Vec<u8>, CloudEnvelopeError> {
    let cipher = create_cipher(key)?;
    let aad = build_base_aad(account_id, item_id, blob_idx)?;
    if envelope.is_empty() {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::TruncatedData,
            "CloudEnvelope v1 is empty",
        ));
    }
    if envelope[0] != VERSION_V1 {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::UnsupportedVersion,
            format!(
                "unsupported CloudEnvelope v1 version byte: 0x{:02x}",
                envelope[0]
            ),
        ));
    }
    if envelope.len() < V1_OVERHEAD_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::TruncatedData,
            format!(
                "CloudEnvelope v1 truncated: expected at least {V1_OVERHEAD_BYTES} bytes, got {}",
                envelope.len()
            ),
        ));
    }

    let nonce = Nonce::try_from(&envelope[1..1 + NONCE_SIZE_BYTES]).expect("12-byte nonce");
    let ct_end = envelope.len() - TAG_SIZE_BYTES;
    let tag = Tag::try_from(&envelope[ct_end..]).expect("16-byte tag");

    let mut plaintext = envelope[1 + NONCE_SIZE_BYTES..ct_end].to_vec();
    cipher
        .decrypt_inout_detached(&nonce, &aad, InOutBuf::from(plaintext.as_mut_slice()), &tag)
        .map_err(|_| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::AuthenticationFailed,
                "CloudEnvelope v1 authentication failed (accountId/itemId/blobIdx/key mismatch or tampered ciphertext)",
            )
        })?;
    Ok(plaintext)
}

/// Validates, encodes, and encrypts `payload` as a v1 inline manifest (`blobIdx = -1`).
/// When `enforce_inline_size_limit` is `true`, enforces the `<= 64 KiB` `inlineCipher` limit.
pub fn encrypt_payload_v1(
    key: &[u8],
    account_id: &str,
    payload: &CloudItemPayloadV1,
    item_id: &str,
    enforce_inline_size_limit: bool,
) -> Result<Vec<u8>, CloudEnvelopeError> {
    let json = payload.encode_to_json()?;
    let envelope = encrypt_v1(key, account_id, item_id, json.as_bytes(), INLINE_BLOB_IDX)?;
    if enforce_inline_size_limit && envelope.len() > MAX_INLINE_CIPHER_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidPayload,
            format!(
                "encrypted inline manifest size {} exceeds max {MAX_INLINE_CIPHER_BYTES} bytes",
                envelope.len()
            ),
        ));
    }
    Ok(envelope)
}

/// Decrypts a v1 inline manifest (`blobIdx = -1`) and decodes a validated [`CloudItemPayloadV1`].
pub fn decrypt_payload_v1(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    envelope: &[u8],
) -> Result<CloudItemPayloadV1, CloudEnvelopeError> {
    let plaintext = decrypt_v1(key, account_id, item_id, envelope, INLINE_BLOB_IDX)?;
    let json_text = String::from_utf8(plaintext).map_err(|err| {
        CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidPayload,
            format!("decrypted CloudItemPayloadV1 is not valid UTF-8: {err}"),
        )
    })?;
    CloudItemPayloadV1::decode_from_json(&json_text)
}

/// Computes lowercase hex SHA-256 and total byte length of `reader` using O(64 KiB) RAM.
pub fn compute_sha256_hex_and_size<R: Read>(
    reader: &mut R,
) -> Result<(String, u64), CloudEnvelopeError> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(CloudEnvelopeError::io(err)),
        }
    }
    Ok((encode_hex_lower(&hasher.finalize()), total))
}

/// Verifies `actual_sha256_hex` against `expected_sha256_hex` in constant time.
pub fn verify_plaintext_sha256(
    actual_sha256_hex: &str,
    expected_sha256_hex: &str,
) -> Result<(), CloudEnvelopeError> {
    if !is_valid_sha256_hex(expected_sha256_hex) || !is_valid_sha256_hex(actual_sha256_hex) {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidPayload,
            "SHA-256 digest must be 64 hex characters",
        ));
    }
    let expected = expected_sha256_hex.to_ascii_lowercase();
    let actual = actual_sha256_hex.to_ascii_lowercase();
    if !bool::from(expected.as_bytes().ct_eq(actual.as_bytes())) {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::Sha256Mismatch,
            format!(
                "CloudEnvelope v2 plaintext SHA-256 mismatch: expected={expected}, actual={actual}"
            ),
        ));
    }
    Ok(())
}

/// Streams plaintext from `reader` into `writer` using `CloudEnvelope` v2 chunked AES-256-GCM
/// with constant `O(chunk_size)` memory (a single reusable `chunk_size + 16B` buffer encrypted in
/// place) and an OS-random 8-byte `noncePrefix`.
#[allow(clippy::too_many_arguments)]
pub fn encrypt_blob_v2<R: Read, W: Write>(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
    reader: &mut R,
    writer: &mut W,
    chunk_size: u32,
    on_progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<CloudBlobEncryptResult, CloudEnvelopeError> {
    let mut nonce_prefix = [0u8; V2_NONCE_PREFIX_SIZE_BYTES];
    getrandom::fill(&mut nonce_prefix).expect("system random source is available");
    encrypt_blob_v2_with_nonce_prefix(
        key,
        account_id,
        item_id,
        blob_idx,
        reader,
        writer,
        chunk_size,
        &nonce_prefix,
        on_progress,
    )
}

/// Deterministic streaming v2 encryption with caller-provided 8-byte `nonce_prefix`.
#[allow(clippy::too_many_arguments)]
pub fn encrypt_blob_v2_with_nonce_prefix<R: Read, W: Write>(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
    reader: &mut R,
    writer: &mut W,
    chunk_size: u32,
    nonce_prefix: &[u8],
    mut on_progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<CloudBlobEncryptResult, CloudEnvelopeError> {
    let cipher = create_cipher(key)?;
    if blob_idx < 0 {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!("CloudEnvelope v2 requires blobIdx >= 0, got {blob_idx}"),
        ));
    }
    validate_chunk_size(chunk_size)?;
    let header = encode_v2_header(chunk_size, nonce_prefix)?;
    let base_aad = build_base_aad(account_id, item_id, blob_idx)?;

    let chunk_size_usize = chunk_size as usize;
    let mut buf = Zeroizing::new(vec![0u8; chunk_size_usize + TAG_SIZE_BYTES]);
    let mut peek = Zeroizing::new([0u8; 1]);
    let mut nonce_bytes = Zeroizing::new([0u8; NONCE_SIZE_BYTES]);
    nonce_bytes[..V2_NONCE_PREFIX_SIZE_BYTES].copy_from_slice(nonce_prefix);
    let mut chunk_aad = Vec::with_capacity(base_aad.len() + 5);
    chunk_aad.extend_from_slice(&base_aad);
    chunk_aad.resize(base_aad.len() + 5, 0);

    let mut hasher = Sha256::new();
    let mut has_peek = false;
    let mut plaintext_total: u64 = 0;
    let mut ciphertext_total: u64 = 0;
    let mut chunk_index: u64 = 0;

    writer.write_all(&header).map_err(CloudEnvelopeError::io)?;
    ciphertext_total += header.len() as u64;

    loop {
        let mut filled = 0;
        if has_peek {
            buf[0] = peek[0];
            filled = 1;
            has_peek = false;
        }
        filled += read_up_to(reader, &mut buf[filled..chunk_size_usize])?;

        let is_final = if filled < chunk_size_usize {
            true
        } else {
            let peek_read = read_up_to(reader, &mut peek[..])?;
            if peek_read == 0 {
                true
            } else {
                has_peek = true;
                false
            }
        };

        if !is_final && chunk_index == u64::from(u32::MAX) {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                format!(
                    "CloudEnvelope v2 chunk index exceeded u32 limit ({})",
                    u32::MAX
                ),
            ));
        }

        let chunk_index_u32 = u32::try_from(chunk_index).map_err(|_| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                format!(
                    "CloudEnvelope v2 chunk index exceeded u32 limit ({})",
                    u32::MAX
                ),
            )
        })?;

        nonce_bytes[V2_NONCE_PREFIX_SIZE_BYTES..].copy_from_slice(&chunk_index_u32.to_be_bytes());
        chunk_aad[base_aad.len()..base_aad.len() + 4]
            .copy_from_slice(&chunk_index_u32.to_be_bytes());
        chunk_aad[base_aad.len() + 4] = u8::from(is_final);

        if filled > 0 {
            hasher.update(&buf[..filled]);
        }

        let nonce = Nonce::try_from(nonce_bytes.as_slice()).expect("12-byte nonce");
        let tag = cipher
            .encrypt_inout_detached(&nonce, &chunk_aad, InOutBuf::from(&mut buf[..filled]))
            .map_err(|_| {
                CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::AuthenticationFailed,
                    format!("CloudEnvelope v2 encryption failed at chunkIndex={chunk_index}"),
                )
            })?;
        buf[filled..filled + TAG_SIZE_BYTES].copy_from_slice(tag.as_slice());

        let written_cipher = filled + TAG_SIZE_BYTES;
        writer
            .write_all(&buf[..written_cipher])
            .map_err(CloudEnvelopeError::io)?;

        plaintext_total += filled as u64;
        ciphertext_total += written_cipher as u64;
        chunk_index += 1;

        if let Some(cb) = on_progress.as_deref_mut() {
            cb(plaintext_total, ciphertext_total);
        }

        if is_final {
            break;
        }
    }

    writer.flush().map_err(CloudEnvelopeError::io)?;

    Ok(CloudBlobEncryptResult {
        plaintext_bytes: plaintext_total,
        ciphertext_bytes: ciphertext_total,
        chunk_count: chunk_index,
        chunk_size,
        plaintext_sha256_hex: encode_hex_lower(&hasher.finalize()),
    })
}

/// Streams and authenticates a `CloudEnvelope` v2 ciphertext stream from `reader` into `writer`
/// using constant `O(chunk_size)` memory (a single reusable `chunk_size + 16B` buffer decrypted
/// in place after GCM tag verification).
pub fn decrypt_blob_v2<R: Read, W: Write>(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
    reader: &mut R,
    writer: &mut W,
    options: DecryptBlobV2Options<'_>,
) -> Result<CloudBlobDecryptResult, CloudEnvelopeError> {
    decrypt_blob_v2_core(
        key, account_id, item_id, blob_idx, reader, writer, None, options,
    )
}

/// Resumes streaming `CloudEnvelope` v2 decryption from `checkpoint` (typically fed by an HTTP
/// `206 Partial Content` response starting at `checkpoint.ciphertext_bytes_consumed`).
///
/// Returns an empty `plaintext_sha256_hex` because earlier chunks were already written before
/// resumption; callers MUST verify the full-file SHA-256 via [`compute_sha256_hex_and_size`] and
/// [`verify_plaintext_sha256`].
#[allow(clippy::too_many_arguments)]
pub fn decrypt_blob_v2_from_checkpoint<R: Read, W: Write>(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
    checkpoint: CloudBlobDownloadCheckpoint,
    reader: &mut R,
    writer: &mut W,
    mut options: DecryptBlobV2Options<'_>,
) -> Result<CloudBlobDecryptResult, CloudEnvelopeError> {
    if checkpoint.completed_chunks == 0 {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            "checkpoint.completed_chunks must be > 0 for resumed decryption",
        ));
    }
    options.expected_plaintext_sha256_hex = None;
    decrypt_blob_v2_core(
        key,
        account_id,
        item_id,
        blob_idx,
        reader,
        writer,
        Some(checkpoint),
        options,
    )
}

#[allow(clippy::too_many_arguments)]
fn decrypt_blob_v2_core<R: Read, W: Write>(
    key: &[u8],
    account_id: &str,
    item_id: &str,
    blob_idx: i32,
    reader: &mut R,
    writer: &mut W,
    resume_from: Option<CloudBlobDownloadCheckpoint>,
    mut options: DecryptBlobV2Options<'_>,
) -> Result<CloudBlobDecryptResult, CloudEnvelopeError> {
    let cipher = create_cipher(key)?;
    if blob_idx < 0 {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidInput,
            format!("CloudEnvelope v2 requires blobIdx >= 0, got {blob_idx}"),
        ));
    }
    let normalized_expected_sha = match options.expected_plaintext_sha256_hex {
        Some(expected) => {
            if !is_valid_sha256_hex(expected) {
                return Err(CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::InvalidPayload,
                    "expectedPlaintextSha256Hex must be 64 hex characters",
                ));
            }
            Some(expected.to_ascii_lowercase())
        }
        None => None,
    };

    let (header, mut plaintext_total, mut ciphertext_total, mut chunk_index) = if let Some(cp) =
        resume_from
    {
        validate_chunk_size(cp.header.chunk_size)?;
        (
            cp.header,
            cp.plaintext_bytes_written,
            cp.ciphertext_bytes_consumed,
            cp.completed_chunks,
        )
    } else {
        let mut header_bytes = [0u8; V2_HEADER_SIZE_BYTES];
        let header_read = read_up_to(reader, &mut header_bytes)?;
        if header_read < V2_HEADER_SIZE_BYTES {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::TruncatedData,
                format!(
                    "CloudEnvelope v2 header truncated: expected {V2_HEADER_SIZE_BYTES} bytes, got {header_read}"
                ),
            ));
        }
        let parsed = decode_v2_header(&header_bytes)?;
        (parsed, 0_u64, V2_HEADER_SIZE_BYTES as u64, 0_u64)
    };

    let chunk_size = header.chunk_size;
    let max_cipher_chunk_size = chunk_size as usize + TAG_SIZE_BYTES;
    let base_aad = build_base_aad(account_id, item_id, blob_idx)?;

    let mut buf = Zeroizing::new(vec![0u8; max_cipher_chunk_size]);
    let mut peek = Zeroizing::new([0u8; 1]);
    let mut nonce_bytes = Zeroizing::new([0u8; NONCE_SIZE_BYTES]);
    nonce_bytes[..V2_NONCE_PREFIX_SIZE_BYTES].copy_from_slice(&header.nonce_prefix);
    let mut chunk_aad = Vec::with_capacity(base_aad.len() + 5);
    chunk_aad.extend_from_slice(&base_aad);
    chunk_aad.resize(base_aad.len() + 5, 0);

    let mut hasher = Sha256::new();
    let mut has_peek = false;

    loop {
        let mut filled = 0;
        if has_peek {
            buf[0] = peek[0];
            filled = 1;
            has_peek = false;
        }
        filled += read_up_to(reader, &mut buf[filled..max_cipher_chunk_size])?;

        if filled == 0 {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::TruncatedData,
                format!(
                    "CloudEnvelope v2 stream ended before final chunk (chunkIndex={chunk_index})"
                ),
            ));
        }
        if filled < TAG_SIZE_BYTES {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::TruncatedData,
                format!(
                    "CloudEnvelope v2 chunk {chunk_index} truncated: {filled} bytes < {TAG_SIZE_BYTES} tag size"
                ),
            ));
        }

        let is_final = if filled < max_cipher_chunk_size {
            true
        } else {
            let peek_read = read_up_to(reader, &mut peek[..])?;
            if peek_read == 0 {
                true
            } else {
                has_peek = true;
                false
            }
        };

        let plain_len = filled - TAG_SIZE_BYTES;
        if is_final && let Some(expected_plain) = options.expected_plaintext_bytes {
            let candidate_total = plaintext_total.saturating_add(plain_len as u64);
            if candidate_total < expected_plain {
                return Err(CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::TruncatedData,
                    format!(
                        "CloudEnvelope v2 stream truncated at chunkIndex={chunk_index}: received {candidate_total} of {expected_plain} plaintext bytes"
                    ),
                ));
            }
        }

        if chunk_index > 0 && filled == TAG_SIZE_BYTES {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("non-canonical empty trailing chunk at chunkIndex={chunk_index}"),
            ));
        }
        if !is_final && chunk_index == u64::from(u32::MAX) {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                format!(
                    "CloudEnvelope v2 chunk index exceeded u32 limit ({})",
                    u32::MAX
                ),
            ));
        }

        let chunk_index_u32 = u32::try_from(chunk_index).map_err(|_| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::ChunkLimitExceeded,
                format!(
                    "CloudEnvelope v2 chunk index exceeded u32 limit ({})",
                    u32::MAX
                ),
            )
        })?;

        nonce_bytes[V2_NONCE_PREFIX_SIZE_BYTES..].copy_from_slice(&chunk_index_u32.to_be_bytes());
        chunk_aad[base_aad.len()..base_aad.len() + 4]
            .copy_from_slice(&chunk_index_u32.to_be_bytes());
        chunk_aad[base_aad.len() + 4] = u8::from(is_final);

        let nonce = Nonce::try_from(nonce_bytes.as_slice()).expect("12-byte nonce");
        let (plain_buf, tag_slice) = buf[..filled].split_at_mut(plain_len);
        let tag = Tag::try_from(&*tag_slice).expect("16-byte tag");
        cipher
            .decrypt_inout_detached(&nonce, &chunk_aad, InOutBuf::from(plain_buf), &tag)
            .map_err(|_| {
                CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::AuthenticationFailed,
                    format!(
                        "CloudEnvelope v2 authentication failed at chunkIndex={chunk_index} (isFinal={is_final})"
                    ),
                )
            })?;

        if plain_len > 0 {
            if resume_from.is_none() {
                hasher.update(&buf[..plain_len]);
            }
            writer
                .write_all(&buf[..plain_len])
                .map_err(CloudEnvelopeError::io)?;
        }

        plaintext_total += plain_len as u64;
        ciphertext_total += filled as u64;
        chunk_index += 1;

        if !is_final && let Some(cb) = options.on_chunk_verified.as_deref_mut() {
            writer.flush().map_err(CloudEnvelopeError::io)?;
            cb(CloudBlobDownloadCheckpoint {
                header,
                completed_chunks: chunk_index,
                plaintext_bytes_written: plaintext_total,
                ciphertext_bytes_consumed: ciphertext_total,
            });
        }
        if let Some(cb) = options.on_progress.as_deref_mut() {
            cb(plaintext_total, ciphertext_total);
        }

        if is_final {
            break;
        }
    }

    writer.flush().map_err(CloudEnvelopeError::io)?;

    let actual_sha256_hex = if resume_from.is_none() {
        encode_hex_lower(&hasher.finalize())
    } else {
        String::new()
    };
    if let Some(expected_sha) = normalized_expected_sha
        && !bool::from(expected_sha.as_bytes().ct_eq(actual_sha256_hex.as_bytes()))
    {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::Sha256Mismatch,
            format!(
                "CloudEnvelope v2 plaintext SHA-256 mismatch: expected={expected_sha}, actual={actual_sha256_hex}"
            ),
        ));
    }

    Ok(CloudBlobDecryptResult {
        plaintext_bytes: plaintext_total,
        ciphertext_bytes: ciphertext_total,
        chunk_count: chunk_index,
        chunk_size,
        plaintext_sha256_hex: actual_sha256_hex,
    })
}

pub(crate) fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn create_cipher(key: &[u8]) -> Result<Aes256Gcm, CloudEnvelopeError> {
    if key.len() != KEY_SIZE_BYTES {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidKey,
            format!(
                "AES-256-GCM key must be {KEY_SIZE_BYTES} bytes, got {}",
                key.len()
            ),
        ));
    }
    let key_arr = Key::<Aes256Gcm>::try_from(key).expect("32-byte key");
    Ok(Aes256Gcm::new(&key_arr))
}

fn validate_chunk_size(chunk_size: u32) -> Result<(), CloudEnvelopeError> {
    if !(MIN_CHUNK_SIZE_BYTES..=MAX_CHUNK_SIZE_BYTES).contains(&chunk_size) {
        return Err(CloudEnvelopeError::new(
            CloudEnvelopeErrorReason::InvalidChunkSize,
            format!(
                "chunkSize must be in {MIN_CHUNK_SIZE_BYTES}..={MAX_CHUNK_SIZE_BYTES}, got {chunk_size}"
            ),
        ));
    }
    Ok(())
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<usize, CloudEnvelopeError> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(CloudEnvelopeError::io(err)),
        }
    }
    Ok(total)
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
