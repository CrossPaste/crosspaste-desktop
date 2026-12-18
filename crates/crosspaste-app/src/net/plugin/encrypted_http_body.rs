//! Port of Kotlin `EncryptedHttpBody.kt` (`EncryptedHttpResourceLimits`, the JSON and chunked
//! response decoders) and of the record framing in `ServerEncryptPluginFactory`.
//!
//! An encrypted JSON body is one `IV ‖ AES-256-CBC` message. An encrypted binary
//! (`application/octet-stream`) response is a sequence of records, each `len (BE i32) ‖
//! message`, so the server can encrypt a file as it streams it.

use std::fmt;

use crosspaste_core::dto::pull::FILE_PULL_PATH;
use crosspaste_core::dto::push::{FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_PREPARE_PATH};
use crosspaste_core::net::ws::{WS_MAX_FRAME_SIZE, WS_MAX_PAYLOAD_SIZE};
use crosspaste_core::paste::file_transfer_limits::{MAX_CHUNK_SIZE, MAX_ICON_SIZE};
use crosspaste_crypto::SecureMessageProcessor;

use crate::protocol::CHUNK_SIZE;

/// One CBC padding block plus the IV.
const MAX_CIPHER_OVERHEAD: i64 = 16 * 2;

pub const MAX_JSON_RESPONSE_PLAINTEXT_SIZE: i64 = WS_MAX_PAYLOAD_SIZE;
pub const MAX_JSON_RESPONSE_CIPHERTEXT_SIZE: i64 =
    MAX_JSON_RESPONSE_PLAINTEXT_SIZE + MAX_CIPHER_OVERHEAD;
pub const MAX_BINARY_RESPONSE_PLAINTEXT_SIZE: i64 = MAX_CHUNK_SIZE;
pub const MAX_BINARY_RECORD_CIPHERTEXT_SIZE: i64 = MAX_CHUNK_SIZE + MAX_CIPHER_OVERHEAD;

/// Kotlin `EncryptResponse.ENCRYPT_CHUNK_SIZE`: the most plaintext one binary record holds.
const ENCRYPT_CHUNK_SIZE: usize = 256 * 1024;

const RECORD_LENGTH_SIZE: usize = size_of::<i32>();

/// Bound file-pull ciphertext while allowing short records from Kotlin's channel reader.
/// The additional 1 MiB is a framing budget for record lengths, IVs, and padding.
pub const MAX_FILE_PULL_WIRE_BYTES: usize = 2 * CHUNK_SIZE;

/// The largest encrypted request body a route accepts. Routes with bodies larger than a
/// control frame are listed here.
pub fn request_ciphertext_limit(path: &str) -> i64 {
    let plaintext_limit = if path == PUSH_PREPARE_PATH {
        WS_MAX_PAYLOAD_SIZE
    } else if path == FILE_PUSH_PATH {
        CHUNK_SIZE as i64
    } else if path == FILE_PULL_PATH {
        // Only a paste ID and a chunk index are sent in a file pull request.
        1024
    } else if path.starts_with(ICON_PUSH_PREFIX) {
        MAX_ICON_SIZE
    } else {
        WS_MAX_FRAME_SIZE
    };
    plaintext_limit + MAX_CIPHER_OVERHEAD
}

#[derive(Debug, PartialEq, Eq)]
pub enum EncryptedBodyError {
    /// Kotlin `EncryptedPayloadException`: a body or record over its limit, or cut short.
    Payload(String),
    /// The peer's key does not decrypt the body (Kotlin `DECRYPT_FAIL`).
    Decrypt,
}

impl fmt::Display for EncryptedBodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Payload(message) => f.write_str(message),
            Self::Decrypt => f.write_str("decrypt fail"),
        }
    }
}

pub fn too_large(description: &str, max_bytes: i64) -> EncryptedBodyError {
    EncryptedBodyError::Payload(format!("{description} exceeds {max_bytes} bytes"))
}

/// Kotlin `decryptJsonResponse`, after the ciphertext has been read within
/// [`MAX_JSON_RESPONSE_CIPHERTEXT_SIZE`].
pub fn decrypt_json_response(
    processor: &SecureMessageProcessor,
    encrypted: &[u8],
) -> Result<Vec<u8>, EncryptedBodyError> {
    let decrypted = processor
        .decrypt(encrypted)
        .map_err(|_| EncryptedBodyError::Decrypt)?;
    if decrypted.len() as i64 > MAX_JSON_RESPONSE_PLAINTEXT_SIZE {
        return Err(too_large(
            "decrypted JSON response",
            MAX_JSON_RESPONSE_PLAINTEXT_SIZE,
        ));
    }
    Ok(decrypted)
}

/// The server half of a binary response: `plaintext` as records of at most
/// [`ENCRYPT_CHUNK_SIZE`] bytes each. Empty input gives no record.
pub fn encrypt_records(processor: &SecureMessageProcessor, plaintext: &[u8]) -> Vec<u8> {
    frame_records(plaintext, |chunk| processor.encrypt(chunk))
}

/// Kotlin `EncryptResponse`'s framing: each chunk becomes its encryption (`IV ‖ ciphertext`)
/// prefixed by that length as a big-endian `i32`.
fn frame_records(plaintext: &[u8], mut encrypt: impl FnMut(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in plaintext.chunks(ENCRYPT_CHUNK_SIZE) {
        let encrypted = encrypt(chunk);
        let length = i32::try_from(encrypted.len()).expect("a record is at most 256 KiB");
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&encrypted);
    }
    out
}

/// Kotlin `decryptChunkedResponse`, fed as the body arrives so that at most one record is
/// buffered.
pub struct ChunkedResponseDecoder<'a> {
    processor: &'a SecureMessageProcessor,
    pending: Vec<u8>,
    plaintext: Vec<u8>,
}

impl<'a> ChunkedResponseDecoder<'a> {
    pub fn new(processor: &'a SecureMessageProcessor) -> Self {
        Self {
            processor,
            pending: Vec::new(),
            plaintext: Vec::new(),
        }
    }

    /// Decrypts every record `bytes` completes.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), EncryptedBodyError> {
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0;
        while let Some(record) = self.next_record(consumed)? {
            let decrypted = self
                .processor
                .decrypt(record)
                .map_err(|_| EncryptedBodyError::Decrypt)?;
            consumed += RECORD_LENGTH_SIZE + record.len();
            if decrypted.len() as i64
                > MAX_BINARY_RESPONSE_PLAINTEXT_SIZE - self.plaintext.len() as i64
            {
                return Err(too_large(
                    "decrypted binary response",
                    MAX_BINARY_RESPONSE_PLAINTEXT_SIZE,
                ));
            }
            self.plaintext.extend_from_slice(&decrypted);
        }
        self.pending.drain(..consumed);
        Ok(())
    }

    /// The record starting at `offset` of the pending bytes, once all of it has arrived.
    fn next_record(&self, offset: usize) -> Result<Option<&[u8]>, EncryptedBodyError> {
        let rest = &self.pending[offset..];
        let Some(length) = rest.first_chunk::<RECORD_LENGTH_SIZE>() else {
            return Ok(None);
        };
        let size = i32::from_be_bytes(*length);
        if size <= 0 || i64::from(size) > MAX_BINARY_RECORD_CIPHERTEXT_SIZE {
            return Err(EncryptedBodyError::Payload(format!(
                "encrypted binary record size {size} is outside 1..{MAX_BINARY_RECORD_CIPHERTEXT_SIZE}"
            )));
        }
        let end = RECORD_LENGTH_SIZE + size as usize;
        Ok(rest.get(RECORD_LENGTH_SIZE..end))
    }

    /// The whole plaintext, once the body has ended.
    pub fn finish(self) -> Result<Vec<u8>, EncryptedBodyError> {
        match self.pending.len() {
            0 => Ok(self.plaintext),
            n if n < RECORD_LENGTH_SIZE => Err(EncryptedBodyError::Payload(
                "truncated encrypted binary record length".into(),
            )),
            _ => Err(EncryptedBodyError::Payload(
                "truncated encrypted binary record".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_crypto::SecureKeyPair;

    use super::*;

    fn processor() -> SecureMessageProcessor {
        let ours = SecureKeyPair::generate();
        let theirs = SecureKeyPair::generate();
        SecureMessageProcessor::new(&ours.crypt.secret, &theirs.crypt.public)
    }

    /// Makes a one-block message (`IV ‖ ciphertext` of `plaintext_len` < 16 bytes) decrypt with
    /// a final padding byte of 0, which PKCS#7 never accepts. In CBC the IV is XORed into the
    /// first block's plaintext, so flipping the IV's last byte by the padding value zeroes it.
    fn break_padding(message: &mut [u8], plaintext_len: usize) {
        assert!(plaintext_len < 16 && message.len() == 32);
        message[15] ^= (16 - plaintext_len) as u8;
    }

    fn decode_in_pieces(
        processor: &SecureMessageProcessor,
        body: &[u8],
        piece: usize,
    ) -> Result<Vec<u8>, EncryptedBodyError> {
        let mut decoder = ChunkedResponseDecoder::new(processor);
        for bytes in body.chunks(piece) {
            decoder.push(bytes)?;
        }
        decoder.finish()
    }

    #[test]
    fn records_round_trip_however_the_body_is_split() {
        let processor = processor();
        let plaintext: Vec<u8> = (0..ENCRYPT_CHUNK_SIZE * 2 + 5).map(|i| i as u8).collect();
        let body = encrypt_records(&processor, &plaintext);
        // Three records: two full chunks and the 5-byte tail.
        let first_length = i32::from_be_bytes(body[..4].try_into().unwrap());
        assert_eq!(first_length as usize, 16 + ENCRYPT_CHUNK_SIZE + 16);

        for piece in [1, 3, 4, 1000, body.len()] {
            assert_eq!(
                decode_in_pieces(&processor, &body, piece).unwrap(),
                plaintext
            );
        }
        assert!(encrypt_records(&processor, &[]).is_empty());
        assert_eq!(decode_in_pieces(&processor, &[], 1).unwrap(), b"");
    }

    /// Bodies the Kotlin `EncryptResponse` hook produced (see docs/rewrite/golden-fixtures.md).
    /// The server is the crypto fixture's key pair `a`, the client `b`.
    #[test]
    fn binary_records_match_kotlin() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use serde_json::Value;

        let vectors: Value =
            serde_json::from_str(include_str!("kotlin_binary_records_golden.json")).unwrap();
        assert_eq!(
            (&vectors["server"], &vectors["client"]),
            (&"a".into(), &"b".into())
        );
        let keys: Value = serde_json::from_str(include_str!(
            "../../../../crosspaste-crypto/tests/fixtures/kotlin_crypto_golden.json"
        ))
        .unwrap();
        let key = |index: usize| {
            let encoded = keys["keyPairs"][index]["secureKeyPair"].as_str().unwrap();
            SecureKeyPair::from_bytes(&STANDARD.decode(encoded).unwrap()).unwrap()
        };
        let (server, client) = (key(0), key(1));
        let client = SecureMessageProcessor::new(&client.crypt.secret, &server.crypt.public);
        let base64 = |value: &Value| STANDARD.decode(value.as_str().unwrap()).unwrap();

        let cases = vectors["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 5);
        let mut split_writes = 0;
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let body = base64(&case["body"]);
            let writes: Vec<Vec<u8>> = case["writes"]
                .as_array()
                .unwrap()
                .iter()
                .map(base64)
                .collect();

            // The client decodes Kotlin's body however it arrives.
            for split in [1, 7, body.len().max(1)] {
                assert_eq!(
                    decode_in_pieces(&client, &body, split).unwrap(),
                    writes.concat(),
                    "{name} in pieces of {split}"
                );
            }

            let mut payloads = Vec::new();
            let mut rest = body.as_slice();
            while let Some((length, tail)) = rest.split_first_chunk::<RECORD_LENGTH_SIZE>() {
                let (payload, tail) = tail.split_at(i32::from_be_bytes(*length) as usize);
                payloads.push(payload);
                rest = tail;
            }
            assert!(rest.is_empty(), "{name}: trailing bytes");
            // Kotlin never merges flushed writes; it may cut one write into several records.
            assert!(payloads.len() >= writes.len(), "{name}: writes merged");
            if payloads.len() > writes.len() {
                split_writes += 1;
            }

            // Framing each of Kotlin's records the Rust way gives Kotlin's body byte for byte.
            let framed: Vec<u8> = payloads
                .iter()
                .flat_map(|payload| {
                    let plaintext = client.decrypt(payload).unwrap();
                    frame_records(&plaintext, |chunk| {
                        assert_eq!(chunk, plaintext.as_slice());
                        payload.to_vec()
                    })
                })
                .collect();
            assert_eq!(framed, body, "{name}");
        }
        assert!(
            split_writes > 0,
            "no case has a write Kotlin cut into records"
        );
    }

    #[test]
    fn malformed_records_are_refused() {
        let processor = processor();
        let body = encrypt_records(&processor, b"hello");

        let truncated = decode_in_pieces(&processor, &body[..body.len() - 1], 7);
        assert!(matches!(truncated, Err(EncryptedBodyError::Payload(_))));
        let truncated_length = decode_in_pieces(&processor, &body[..2], 7);
        assert!(matches!(
            truncated_length,
            Err(EncryptedBodyError::Payload(_))
        ));

        for size in [0, -1, MAX_BINARY_RECORD_CIPHERTEXT_SIZE as i32 + 1] {
            let result = decode_in_pieces(&processor, &size.to_be_bytes(), 4);
            assert!(
                matches!(result, Err(EncryptedBodyError::Payload(_))),
                "{size}"
            );
        }

        // A record whose padding cannot be valid, whatever the key.
        let mut tampered = body.clone();
        break_padding(&mut tampered[RECORD_LENGTH_SIZE..], b"hello".len());
        assert_eq!(
            decode_in_pieces(&processor, &tampered, 64),
            Err(EncryptedBodyError::Decrypt)
        );
        // CBC has no integrity check: another key's record usually fails its padding, but about
        // 1 in 256 decrypts to garbage. Either way it never yields the plaintext.
        let other_key = encrypt_records(&self::processor(), b"hello");
        assert_ne!(
            decode_in_pieces(&processor, &other_key, 64),
            Ok(b"hello".to_vec())
        );
    }

    #[test]
    fn json_responses_decrypt_whole() {
        let processor = processor();
        let encrypted = processor.encrypt(br#"{"a":1}"#);
        assert_eq!(
            decrypt_json_response(&processor, &encrypted).unwrap(),
            br#"{"a":1}"#
        );
        let mut tampered = encrypted.clone();
        break_padding(&mut tampered, br#"{"a":1}"#.len());
        assert_eq!(
            decrypt_json_response(&processor, &tampered),
            Err(EncryptedBodyError::Decrypt)
        );
        // Another key usually fails the padding check; it never yields the plaintext.
        assert_ne!(
            decrypt_json_response(&self::processor(), &encrypted),
            Ok(br#"{"a":1}"#.to_vec())
        );
    }

    #[test]
    fn request_limits_follow_the_route() {
        let limit = |path| request_ciphertext_limit(path) - MAX_CIPHER_OVERHEAD;
        assert_eq!(limit("/sync/paste"), WS_MAX_PAYLOAD_SIZE);
        assert_eq!(limit(FILE_PUSH_PATH), CHUNK_SIZE as i64);
        assert_eq!(limit(FILE_PULL_PATH), 1024);
        assert_eq!(limit("/sync/icon/push/abc"), MAX_ICON_SIZE);
        assert_eq!(limit("/sync/heartbeat/syncInfo"), WS_MAX_FRAME_SIZE);
    }
}
