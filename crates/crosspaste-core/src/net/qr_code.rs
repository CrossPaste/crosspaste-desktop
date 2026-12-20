//! Port of Kotlin `QRCodeGenerator` (`encodeSyncInfo` / `decodeSyncInfo`): encodes this device's
//! [`SyncInfo`] JSON with a 6-digit random bearer token into the Base64 QR payload scanned by
//! CrossPaste mobile clients.
//!
//! Wire format (identical to Kotlin `QRCodeGenerator.kt`):
//! 1. Serialize `SyncInfo` as compact UTF-8 JSON bytes (`size = bytes.len()`).
//! 2. Right-rotate the JSON bytes by `offset = token % size`.
//! 3. Append `token` as 4 big-endian bytes (`i32::to_be_bytes`).
//! 4. Standard Base64-encode the result.

use std::fmt;

use crate::codec;
use crate::dto::sync::SyncInfo;

#[derive(Debug)]
pub enum QrCodeDecodeError {
    Base64(base64::DecodeError),
    TooShort,
    InvalidToken,
    Json(serde_json::Error),
}

impl fmt::Display for QrCodeDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base64(e) => write!(f, "invalid base64: {e}"),
            Self::TooShort => f.write_str("decoded bytes too short to contain token"),
            Self::InvalidToken => f.write_str("negative QR bearer token"),
            Self::Json(e) => write!(f, "invalid SyncInfo JSON: {e}"),
        }
    }
}

impl std::error::Error for QrCodeDecodeError {}

/// Encodes `sync_info` and a non-negative 6-digit `token` (`0..=999_999`) into Kotlin's
/// Base64 QR code payload.
pub fn encode(sync_info: &SyncInfo, token: i32) -> serde_json::Result<String> {
    let bytes = serde_json::to_vec(sync_info)?;
    Ok(encode_bytes(&bytes, token))
}

/// Low-level byte encoder matching Kotlin `QRCodeGenerator.encodeSyncInfo`.
pub fn encode_bytes(sync_info_bytes: &[u8], token: i32) -> String {
    let mut salted = sync_info_bytes.to_vec();
    if !salted.is_empty() {
        let offset = token.rem_euclid(salted.len() as i32) as usize;
        salted.rotate_right(offset);
    }
    salted.extend_from_slice(&token.to_be_bytes());
    codec::base64_encode(&salted)
}

/// Decodes a Kotlin `QRCodeGenerator` Base64 payload back into `(SyncInfo, token)`.
pub fn decode(encoded: &str) -> Result<(SyncInfo, i32), QrCodeDecodeError> {
    let decoded = codec::base64_decode(encoded).map_err(QrCodeDecodeError::Base64)?;
    if decoded.len() < 4 {
        return Err(QrCodeDecodeError::TooShort);
    }
    let split = decoded.len() - 4;
    let token = i32::from_be_bytes([
        decoded[split],
        decoded[split + 1],
        decoded[split + 2],
        decoded[split + 3],
    ]);
    if token < 0 {
        return Err(QrCodeDecodeError::InvalidToken);
    }
    let mut payload = decoded[..split].to_vec();
    if !payload.is_empty() {
        let offset = (token as usize) % payload.len();
        payload.rotate_left(offset);
    }
    let sync_info = serde_json::from_slice(&payload).map_err(QrCodeDecodeError::Json)?;
    Ok((sync_info, token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_info::AppInfo;
    use crate::dto::sync::{EndpointInfo, HostInfo};
    use crate::platform::Platform;

    fn sample_sync_info() -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: "inst-123".to_owned(),
                app_version: "3.0.0".to_owned(),
                app_revision: "abc123".to_owned(),
                user_name: "alice".to_owned(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: "dev-123".to_owned(),
                device_name: "MacBook Pro".to_owned(),
                platform: Platform {
                    name: Platform::MACOS.to_owned(),
                    arch: "aarch64".to_owned(),
                    bit_mode: 64,
                    version: "15.0".to_owned(),
                },
                host_info_list: vec![HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.42".to_owned(),
                    last_seen: 0,
                }],
                port: 54321,
            },
        }
    }

    #[test]
    fn encode_matches_kotlin_rotation_and_big_endian_token() {
        // Kotlin `encodeSyncInfo("ABCD".encodeToByteArray(), 1)`:
        // size=4, offset=1%4=1 -> rotated[i] = original[(i-1+4)%4] -> "DABC"
        // salted = "DABC" + [0, 0, 0, 1]
        let encoded = encode_bytes(b"ABCD", 1);
        let decoded = codec::base64_decode(&encoded).unwrap();
        assert_eq!(&decoded[..4], b"DABC");
        assert_eq!(&decoded[4..], &[0, 0, 0, 1]);

        // Zero offset (token divisible by size) leaves bytes unchanged.
        let encoded_zero = encode_bytes(b"ABCD", 8);
        let decoded_zero = codec::base64_decode(&encoded_zero).unwrap();
        assert_eq!(&decoded_zero[..4], b"ABCD");
        assert_eq!(&decoded_zero[4..], &[0, 0, 0, 8]);
    }

    #[test]
    fn round_trips_sync_info_across_tokens() {
        let info = sample_sync_info();
        for token in [0, 1, 42, 123_456, 999_999] {
            let encoded = encode(&info, token).unwrap();
            let (decoded_info, decoded_token) = decode(&encoded).unwrap();
            assert_eq!(decoded_info, info);
            assert_eq!(decoded_token, token);
        }
    }

    #[test]
    fn decode_rejects_short_and_negative_token_payloads() {
        assert!(matches!(
            decode(&codec::base64_encode(b"abc")),
            Err(QrCodeDecodeError::TooShort)
        ));
        let neg = codec::base64_encode(&(-1i32).to_be_bytes());
        assert!(matches!(decode(&neg), Err(QrCodeDecodeError::InvalidToken)));
    }
}
