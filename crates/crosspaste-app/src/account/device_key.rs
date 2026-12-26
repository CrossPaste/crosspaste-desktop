//! Device signing key adapter for `crosspaste-cloud`.
//!
//! Uses this device's persisted P-256 ECDSA signing key (`SecureKeyPair::sign`) to:
//! - export the base64-encoded DER SubjectPublicKeyInfo (`signPublicKey`) for registration,
//! - compute its SHA-256 hex fingerprint to detect local key regeneration, and
//! - sign `/v1/auth/device-token` proofs (`"crosspaste-cloud-auth" || deviceId || timestamp || nonce`).

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use crosspaste_crypto::{SecureKeyPair, random_bytes, signature};
use sha2::{Digest, Sha256};

const PROOF_PREFIX: &str = "crosspaste-cloud-auth";
const NONCE_BYTES: usize = 24;

#[derive(Clone)]
pub struct CloudDeviceKey {
    key_pair: Arc<SecureKeyPair>,
}

impl CloudDeviceKey {
    pub fn new(key_pair: Arc<SecureKeyPair>) -> Self {
        Self { key_pair }
    }

    /// Standard base64 of the 91-byte DER SubjectPublicKeyInfo for this device's ECDSA P-256 key.
    pub fn public_key_base64(&self) -> String {
        STANDARD.encode(self.key_pair.sign_public_key_bytes())
    }

    /// Lowercase hex SHA-256 of the DER SPKI public key, used to detect local identity regeneration.
    pub fn fingerprint(&self) -> String {
        sha256_hex(&self.key_pair.sign_public_key_bytes())
    }

    /// Generates a fresh 24-byte random nonce encoded as 32 unpadded base64url chars (server requires >= 22).
    pub fn random_nonce() -> String {
        URL_SAFE_NO_PAD.encode(random_bytes(NONCE_BYTES))
    }

    /// Signs `"crosspaste-cloud-auth" || device_id || timestamp || nonce` with ECDSA P-256 / SHA-256
    /// and encodes the DER signature as unpadded base64url.
    pub fn sign_proof(&self, device_id: &str, timestamp: i64, nonce: &str) -> String {
        let message = format!("{PROOF_PREFIX}{device_id}{timestamp}{nonce}");
        let der_sig = signature::sign_data(&self.key_pair.sign.secret, message.as_bytes());
        URL_SAFE_NO_PAD.encode(der_sig)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_key_exports_spki_fingerprint_and_verifiable_der_proof() {
        let key_pair = Arc::new(SecureKeyPair::generate());
        let device_key = CloudDeviceKey::new(key_pair.clone());

        let spki_b64 = device_key.public_key_base64();
        let spki_der = STANDARD.decode(&spki_b64).unwrap();
        assert_eq!(spki_der.len(), 91);
        assert_eq!(device_key.fingerprint().len(), 64);

        let nonce = CloudDeviceKey::random_nonce();
        assert_eq!(nonce.len(), 32);

        let device_id = "11111111-2222-3333-4444-555555555555";
        let ts = 1_760_000_000i64;
        let proof_b64url = device_key.sign_proof(device_id, ts, &nonce);
        let proof_der = URL_SAFE_NO_PAD.decode(&proof_b64url).unwrap();
        assert_eq!(proof_der[0], 0x30, "expected DER sequence");

        let expected_msg = format!("crosspaste-cloud-auth{device_id}{ts}{nonce}");
        assert!(signature::verify_data(
            &key_pair.sign.public,
            &proof_der,
            expected_msg.as_bytes()
        ));
        assert!(!signature::verify_data(
            &key_pair.sign.public,
            &proof_der,
            b"crosspaste-cloud-auth-tampered"
        ));
    }
}
