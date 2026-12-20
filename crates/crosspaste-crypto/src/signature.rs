//! Port of Kotlin `CryptographyUtils.signData` / `verifyData`: ECDSA over P-256 with SHA-256,
//! DER-encoded signatures.
//!
//! Rust signs with RFC 6979 deterministic nonces where the JDK uses random ones; both produce
//! valid signatures for the other side. Verification accepts high-S signatures, as the JDK
//! does and emits.

use crosspaste_core::codec;
use crosspaste_core::dto::secure::{PairingRequest, PairingResponse};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p256::{PublicKey, SecretKey};

pub fn sign_data(private_key: &SecretKey, data: &[u8]) -> Vec<u8> {
    let signature: Signature = SigningKey::from(private_key).sign(data);
    signature.to_der().as_bytes().to_vec()
}

/// False for a malformed signature as well as a wrong one.
pub fn verify_data(public_key: &PublicKey, signature: &[u8], data: &[u8]) -> bool {
    let Ok(signature) = DerSignature::try_from(signature) else {
        return false;
    };
    let Ok(signature) = Signature::try_from(signature) else {
        return false;
    };
    VerifyingKey::from(public_key)
        .verify(data, &signature)
        .is_ok()
}

fn pairing_request_signing_payload(request: &PairingRequest) -> String {
    format!(
        "{}{}{}{}",
        codec::base64_encode(&request.sign_public_key),
        codec::base64_encode(&request.crypt_public_key),
        request.token,
        request.timestamp
    )
}

fn pairing_response_signing_payload(response: &PairingResponse) -> String {
    format!(
        "{}{}{}",
        codec::base64_encode(&response.sign_public_key),
        codec::base64_encode(&response.crypt_public_key),
        response.timestamp
    )
}

/// Port of Kotlin `CryptographyUtils.signPairingRequest`.
pub fn sign_pairing_request(private_key: &SecretKey, request: &PairingRequest) -> Vec<u8> {
    let payload = pairing_request_signing_payload(request);
    sign_data(private_key, payload.as_bytes())
}

/// Port of Kotlin `CryptographyUtils.verifyPairingRequest`.
pub fn verify_pairing_request(
    public_key: &PublicKey,
    request: &PairingRequest,
    signature: &[u8],
) -> bool {
    let payload = pairing_request_signing_payload(request);
    verify_data(public_key, signature, payload.as_bytes())
}

/// Port of Kotlin `CryptographyUtils.signPairingResponse`.
pub fn sign_pairing_response(private_key: &SecretKey, response: &PairingResponse) -> Vec<u8> {
    let payload = pairing_response_signing_payload(response);
    sign_data(private_key, payload.as_bytes())
}

/// Port of Kotlin `CryptographyUtils.verifyPairingResponse`.
pub fn verify_pairing_response(
    public_key: &PublicKey,
    response: &PairingResponse,
    signature: &[u8],
) -> bool {
    let payload = pairing_response_signing_payload(response);
    verify_data(public_key, signature, payload.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EcKeyPair;

    #[test]
    fn signature_round_trips_and_binds_key_and_data() {
        let key = EcKeyPair::generate();
        let other = EcKeyPair::generate();
        let signature = sign_data(&key.secret, b"payload");
        assert_eq!(signature[0], 0x30, "DER sequence");
        assert!(verify_data(&key.public, &signature, b"payload"));
        assert!(!verify_data(&key.public, &signature, b"payload!"));
        assert!(!verify_data(&other.public, &signature, b"payload"));
    }

    #[test]
    fn malformed_signatures_are_rejected() {
        let key = EcKeyPair::generate();
        let mut signature = sign_data(&key.secret, b"payload");
        assert!(!verify_data(&key.public, &[], b"payload"));
        assert!(!verify_data(
            &key.public,
            &signature[..signature.len() - 1],
            b"payload"
        ));
        let last = signature.len() - 1;
        signature[last] ^= 1;
        assert!(!verify_data(&key.public, &signature, b"payload"));
    }

    #[test]
    fn structurally_malformed_signatures_are_rejected() {
        let key = EcKeyPair::generate();
        let raw: Signature = SigningKey::from(&key.secret).sign(b"payload");
        // A bare r||s (the P1363 form) is not DER.
        assert!(!verify_data(&key.public, &raw.to_bytes(), b"payload"));
        // r = 0 or s = 0, DER-encoded.
        for zeroed in [
            [0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x01],
            [0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x00],
        ] {
            assert!(!verify_data(&key.public, &zeroed, b"payload"));
        }
    }

    #[test]
    fn pairing_request_and_response_signatures_round_trip_and_bind_fields() {
        let key = EcKeyPair::generate();
        let req = PairingRequest {
            sign_public_key: vec![1, 2, 3, 4],
            crypt_public_key: vec![5, 6, 7, 8],
            token: 420_619,
            timestamp: 1_700_000_000_000,
        };
        let sig = sign_pairing_request(&key.secret, &req);
        assert!(verify_pairing_request(&key.public, &req, &sig));

        let mut tampered = req.clone();
        tampered.token += 1;
        assert!(!verify_pairing_request(&key.public, &tampered, &sig));

        let resp = PairingResponse {
            sign_public_key: vec![1, 2, 3, 4],
            crypt_public_key: vec![9, 10, 11, 12],
            timestamp: 1_700_000_001_000,
        };
        let resp_sig = sign_pairing_response(&key.secret, &resp);
        assert!(verify_pairing_response(&key.public, &resp, &resp_sig));

        let mut tampered_resp = resp.clone();
        tampered_resp.timestamp += 1;
        assert!(!verify_pairing_response(
            &key.public,
            &tampered_resp,
            &resp_sig
        ));
    }
}
