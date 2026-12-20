//! Port of desktop `EncryptUtils`: how the macOS key store protects `secure.data`.
//!
//! The file holds `IV(16) ‖ AES-256-CBC(SecureKeyPair bytes)`; the AES key lives in the
//! Keychain as a standard base64 string.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::{Error, aes_cbc};

pub type AesKey = [u8; aes_cbc::KEY_LEN];

/// Kotlin: `generateAESKey`.
pub fn generate_key() -> AesKey {
    let mut key = [0u8; aes_cbc::KEY_LEN];
    getrandom::fill(&mut key).expect("system random source is available");
    key
}

/// Kotlin: `secretKeyToString`.
pub fn key_to_string(key: &AesKey) -> String {
    STANDARD.encode(key)
}

/// Kotlin: `stringToSecretKey`. Only 32-byte keys are accepted; Kotlin also takes 16 and 24
/// (see `docs/rewrite/divergences/identity-and-pairing.md`).
pub fn key_from_string(encoded: &str) -> Result<AesKey, Error> {
    let bytes = STANDARD.decode(encoded).map_err(|_| Error::InvalidAesKey)?;
    bytes.try_into().map_err(|_| Error::InvalidAesKey)
}

/// Kotlin: `encryptData`.
pub fn encrypt(key: &AesKey, data: &[u8]) -> Vec<u8> {
    aes_cbc::encrypt(key, data)
}

/// Kotlin: `decryptData`.
pub fn decrypt(key: &AesKey, data: &[u8]) -> Result<Vec<u8>, Error> {
    aes_cbc::decrypt(key, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_string_round_trips() {
        let key = generate_key();
        assert_eq!(key_from_string(&key_to_string(&key)).unwrap(), key);
        assert_eq!(key_from_string("AAAA"), Err(Error::InvalidAesKey));
        assert_eq!(key_from_string("not base64!"), Err(Error::InvalidAesKey));
    }
}
