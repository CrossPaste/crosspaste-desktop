//! Protocol v4 TLS certificate bootstrap messages for seamlessly upgrading existing paired peers.
//! Byte fields are Base64.

use serde::{Deserialize, Serialize};

use crate::codec::base64_bytes;

/// Endpoint that issues a single-use TLS bootstrap challenge bound to the client's TLS certificate.
pub const TLS_BOOTSTRAP_CHALLENGE_PATH: &str = "/sync/tls/bootstrap/challenge";
/// Endpoint that verifies the peer-authenticated bootstrap MAC and pins both TLS certificates.
pub const TLS_BOOTSTRAP_CONFIRM_PATH: &str = "/sync/tls/bootstrap/confirm";

/// Response to `GET /sync/tls/bootstrap/challenge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsBootstrapChallengeResponse {
    #[serde(with = "base64_bytes")]
    pub challenge_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub server_nonce: Vec<u8>,
}

/// Request body for `POST /sync/tls/bootstrap/confirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsBootstrapConfirmRequest {
    #[serde(with = "base64_bytes")]
    pub challenge_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub client_nonce: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub client_spki_sha256: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub client_mac: Vec<u8>,
}

/// Response to `POST /sync/tls/bootstrap/confirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsBootstrapConfirmResponse {
    #[serde(with = "base64_bytes")]
    pub server_mac: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn bootstrap_dtos_encode_camel_case_base64_and_round_trip() {
        let challenge = TlsBootstrapChallengeResponse {
            challenge_id: vec![0x11; 16],
            server_nonce: vec![0x22; 32],
        };
        let challenge_json = serde_json::to_string(&challenge).unwrap();
        let challenge_val: serde_json::Value = serde_json::from_str(&challenge_json).unwrap();
        assert_eq!(
            challenge_val["challengeId"],
            codec::base64_encode(&challenge.challenge_id)
        );
        assert_eq!(
            challenge_val["serverNonce"],
            codec::base64_encode(&challenge.server_nonce)
        );
        assert_eq!(
            serde_json::from_str::<TlsBootstrapChallengeResponse>(&challenge_json).unwrap(),
            challenge
        );

        let confirm_req = TlsBootstrapConfirmRequest {
            challenge_id: vec![0x11; 16],
            client_nonce: vec![0x33; 32],
            client_spki_sha256: vec![0x44; 32],
            client_mac: vec![0x55; 32],
        };
        let confirm_req_json = serde_json::to_string(&confirm_req).unwrap();
        let confirm_req_val: serde_json::Value = serde_json::from_str(&confirm_req_json).unwrap();
        assert_eq!(
            confirm_req_val["challengeId"],
            codec::base64_encode(&confirm_req.challenge_id)
        );
        assert_eq!(
            confirm_req_val["clientNonce"],
            codec::base64_encode(&confirm_req.client_nonce)
        );
        assert_eq!(
            confirm_req_val["clientSpkiSha256"],
            codec::base64_encode(&confirm_req.client_spki_sha256)
        );
        assert_eq!(
            confirm_req_val["clientMac"],
            codec::base64_encode(&confirm_req.client_mac)
        );
        assert_eq!(
            serde_json::from_str::<TlsBootstrapConfirmRequest>(&confirm_req_json).unwrap(),
            confirm_req
        );

        let confirm_resp = TlsBootstrapConfirmResponse {
            server_mac: vec![0x66; 32],
        };
        let confirm_resp_json = serde_json::to_string(&confirm_resp).unwrap();
        let confirm_resp_val: serde_json::Value = serde_json::from_str(&confirm_resp_json).unwrap();
        assert_eq!(
            confirm_resp_val["serverMac"],
            codec::base64_encode(&confirm_resp.server_mac)
        );
        assert_eq!(
            serde_json::from_str::<TlsBootstrapConfirmResponse>(&confirm_resp_json).unwrap(),
            confirm_resp
        );
    }

    #[test]
    fn bootstrap_dtos_ignore_unknown_fields_and_reject_invalid_base64() {
        let challenge: TlsBootstrapChallengeResponse = serde_json::from_str(&format!(
            r#"{{"challengeId":"{}","serverNonce":"{}","extraField":123}}"#,
            codec::base64_encode(&[1, 2, 3]),
            codec::base64_encode(&[4, 5, 6]),
        ))
        .unwrap();
        assert_eq!(challenge.challenge_id, vec![1, 2, 3]);
        assert_eq!(challenge.server_nonce, vec![4, 5, 6]);

        let confirm_req: TlsBootstrapConfirmRequest = serde_json::from_str(&format!(
            r#"{{"challengeId":"{}","clientNonce":"{}","clientSpkiSha256":"{}","clientMac":"{}","unknown":"x"}}"#,
            codec::base64_encode(&[1]),
            codec::base64_encode(&[2]),
            codec::base64_encode(&[3]),
            codec::base64_encode(&[4]),
        ))
        .unwrap();
        assert_eq!(confirm_req.client_spki_sha256, vec![3]);
        assert_eq!(confirm_req.client_mac, vec![4]);

        let confirm_resp: TlsBootstrapConfirmResponse = serde_json::from_str(&format!(
            r#"{{"serverMac":"{}","unknown":true}}"#,
            codec::base64_encode(&[9, 8]),
        ))
        .unwrap();
        assert_eq!(confirm_resp.server_mac, vec![9, 8]);

        assert!(
            serde_json::from_str::<TlsBootstrapConfirmResponse>(r#"{"serverMac":"***"}"#).is_err()
        );
    }
}
