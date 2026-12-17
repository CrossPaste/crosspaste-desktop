//! Legacy (v1/v2) key exchange, pairing and trust messages. Byte fields are Base64.

use serde::{Deserialize, Serialize};

use crate::codec::{base64_bytes, base64_bytes_opt};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyExchangeRequest {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyExchangeResponse {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRequest {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub token: i32,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingResponse {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRequest {
    pub pairing_request: PairingRequest,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
    /// Optional 32-byte SHA-256 fingerprint of the client's TLS certificate SPKI.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub client_tls_spki_sha256: Option<Vec<u8>>,
    /// ECDSA signature over the canonical QR TLS binding payload when `client_tls_spki_sha256`
    /// is provided.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub client_tls_spki_signature: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustResponse {
    pub pairing_response: PairingResponse,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustConfirmRequest {
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustConfirmResponse {
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn trust_request_tls_fields_are_optional_and_ignore_unknown_fields() {
        let base = TrustRequest {
            pairing_request: PairingRequest {
                sign_public_key: vec![1; 32],
                crypt_public_key: vec![2; 32],
                token: 123_456,
                timestamp: 1_765_000_000_000,
            },
            signature: vec![3; 64],
            client_tls_spki_sha256: None,
            client_tls_spki_signature: None,
        };
        let legacy_json = serde_json::to_string(&base).unwrap();
        assert!(!legacy_json.contains("clientTlsSpkiSha256"));
        assert!(!legacy_json.contains("clientTlsSpkiSignature"));
        assert_eq!(
            serde_json::from_str::<TrustRequest>(&legacy_json).unwrap(),
            base
        );

        let spki = vec![0x42; 32];
        let sig = vec![0x99; 64];
        let v4 = TrustRequest {
            client_tls_spki_sha256: Some(spki.clone()),
            client_tls_spki_signature: Some(sig.clone()),
            ..base
        };
        let mut value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&v4).unwrap()).unwrap();
        assert_eq!(value["clientTlsSpkiSha256"], codec::base64_encode(&spki));
        assert_eq!(value["clientTlsSpkiSignature"], codec::base64_encode(&sig));
        value["extra"] = serde_json::json!(42);
        assert_eq!(serde_json::from_value::<TrustRequest>(value).unwrap(), v4);
    }
}
