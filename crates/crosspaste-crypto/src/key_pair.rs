//! Port of `SecureKeyPair` and `SecureKeyPairSerializer`.
//!
//! The identity is two P-256 key pairs: one for signing (ECDSA), one for key agreement (ECDH).
//! Containers are `len(BE i32) ‖ bytes` segments: a key pair is `public DER, private DER`, and a
//! secure key pair is `sign key pair, crypt key pair`.
//!
//! DER formats are what the Kotlin JDK provider writes: public keys are X.509
//! SubjectPublicKeyInfo with an uncompressed point (91 bytes); private keys are PKCS#8 holding a
//! SEC1 `ECPrivateKey` with the scalar padded to 32 bytes and no embedded public key (67 bytes).

use p256::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use p256::{PublicKey, SecretKey};

use crate::Error;

/// PKCS#8 header for a P-256 key as the JDK encodes it; the 32-byte scalar follows.
const PRIVATE_KEY_DER_PREFIX: [u8; 35] = [
    0x30, 0x41, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x27, 0x30, 0x25, 0x02, 0x01,
    0x01, 0x04, 0x20,
];

#[derive(Clone, Debug)]
pub struct EcKeyPair {
    pub public: PublicKey,
    pub secret: SecretKey,
}

impl EcKeyPair {
    pub fn generate() -> Self {
        let secret = loop {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).expect("system random source is available");
            // Fails only for zero or a value at or above the group order: practically never.
            if let Ok(secret) = SecretKey::from_slice(&bytes) {
                break secret;
            }
        };
        Self {
            public: secret.public_key(),
            secret,
        }
    }

    /// Kotlin: `encodeSignKeyPair` / `encodeCryptKeyPair`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_segment(&mut out, &encode_public_key(&self.public));
        write_segment(&mut out, &encode_private_key(&self.secret));
        out
    }

    /// Kotlin: `decodeSignKeyPair` / `decodeCryptKeyPair`. Like Kotlin, does not check that the
    /// two halves belong together.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (public, rest) = read_segment(bytes, "public key")?;
        let (secret, _) = read_segment(rest, "private key")?;
        Ok(Self {
            public: decode_public_key(public)?,
            secret: decode_private_key(secret)?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct SecureKeyPair {
    pub sign: EcKeyPair,
    pub crypt: EcKeyPair,
}

impl SecureKeyPair {
    /// Kotlin: `CryptographyUtils.generateSecureKeyPair`.
    pub fn generate() -> Self {
        Self {
            sign: EcKeyPair::generate(),
            crypt: EcKeyPair::generate(),
        }
    }

    /// Kotlin: `encodeSecureKeyPair`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_segment(&mut out, &self.sign.to_bytes());
        write_segment(&mut out, &self.crypt.to_bytes());
        out
    }

    /// Kotlin: `decodeSecureKeyPair`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (sign, rest) = read_segment(bytes, "sign key pair")?;
        let (crypt, _) = read_segment(rest, "crypt key pair")?;
        Ok(Self {
            sign: EcKeyPair::from_bytes(sign)?,
            crypt: EcKeyPair::from_bytes(crypt)?,
        })
    }

    /// The bytes peers see and store for this device's signing key.
    pub fn sign_public_key_bytes(&self) -> Vec<u8> {
        encode_public_key(&self.sign.public)
    }

    /// The bytes peers see and store for this device's key-agreement key.
    pub fn crypt_public_key_bytes(&self) -> Vec<u8> {
        encode_public_key(&self.crypt.public)
    }
}

/// Kotlin: `encodeSignPublicKey` / `encodeCryptPublicKey`.
pub fn encode_public_key(key: &PublicKey) -> Vec<u8> {
    key.to_public_key_der()
        .expect("P-256 public key encodes")
        .into_vec()
}

/// Kotlin: `decodeSignPublicKey` / `decodeCryptPublicKey`.
pub fn decode_public_key(der: &[u8]) -> Result<PublicKey, Error> {
    PublicKey::from_public_key_der(der).map_err(|_| Error::InvalidKey("public key"))
}

/// Kotlin: `encodeSignPrivateKey` / `encodeCryptPrivateKey`.
pub fn encode_private_key(key: &SecretKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(PRIVATE_KEY_DER_PREFIX.len() + 32);
    out.extend_from_slice(&PRIVATE_KEY_DER_PREFIX);
    out.extend_from_slice(&key.to_bytes());
    out
}

/// Kotlin: `decodeSignPrivateKey` / `decodeCryptPrivateKey`. Accepts any well-formed PKCS#8
/// P-256 key, with or without an embedded public key. An embedded public key that does not match
/// the scalar is rejected (the JDK ignores it); see
/// `docs/rewrite/divergences/identity-and-pairing.md`.
pub fn decode_private_key(der: &[u8]) -> Result<SecretKey, Error> {
    SecretKey::from_pkcs8_der(der).map_err(|_| Error::InvalidKey("private key"))
}

fn write_segment(out: &mut Vec<u8>, segment: &[u8]) {
    let len = i32::try_from(segment.len()).expect("segment fits in i32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(segment);
}

/// Kotlin: `readSegment`. Trailing bytes after the last segment are ignored, as in Kotlin.
fn read_segment<'a>(bytes: &'a [u8], label: &'static str) -> Result<(&'a [u8], &'a [u8]), Error> {
    let (len, rest) = bytes
        .split_first_chunk::<4>()
        .ok_or(Error::Truncated(label))?;
    let len = usize::try_from(i32::from_be_bytes(*len)).map_err(|_| Error::Truncated(label))?;
    if rest.len() < len {
        return Err(Error::Truncated(label));
    }
    Ok(rest.split_at(len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_key_pair_round_trips() {
        let key_pair = SecureKeyPair::generate();
        let bytes = key_pair.to_bytes();
        let decoded = SecureKeyPair::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.to_bytes(), bytes);
        assert_eq!(decoded.sign_public_key_bytes().len(), 91);
        assert_eq!(encode_private_key(&decoded.crypt.secret).len(), 67);
    }

    #[test]
    fn rejects_truncated_and_negative_segments() {
        let bytes = SecureKeyPair::generate().to_bytes();
        for len in [0, 3, 4, 50, bytes.len() - 1] {
            assert!(
                SecureKeyPair::from_bytes(&bytes[..len]).is_err(),
                "len {len}"
            );
        }
        let mut negative = bytes.clone();
        negative[..4].copy_from_slice(&(-1i32).to_be_bytes());
        assert_eq!(
            SecureKeyPair::from_bytes(&negative).unwrap_err(),
            Error::Truncated("sign key pair")
        );
    }

    #[test]
    fn rejects_garbage_der() {
        let mut bytes = Vec::new();
        write_segment(&mut bytes, b"not a key");
        write_segment(&mut bytes, b"not a key");
        assert_eq!(
            EcKeyPair::from_bytes(&bytes).unwrap_err(),
            Error::InvalidKey("public key")
        );
    }
}
