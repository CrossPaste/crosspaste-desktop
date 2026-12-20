//! Port of Kotlin `PairingKeySchedule` and `PairingSessionKeys`: independent keys derived from
//! one PAKE output with RFC 5869 HKDF-SHA256, the transcript hash as salt. No key serves two
//! purposes.

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use super::{
    CONTEXT_ACCEPTOR_COMMIT_ACK, CONTEXT_ACCEPTOR_CONFIRM, CONTEXT_ACCEPTOR_IDENTITY,
    CONTEXT_INITIATOR_COMMIT, CONTEXT_INITIATOR_CONFIRM, CONTEXT_INITIATOR_IDENTITY,
    DERIVED_KEY_SIZE, LABEL_COMMIT_RECEIPT, LABEL_CONFIRM_ACCEPTOR, LABEL_CONFIRM_INITIATOR,
    LABEL_HANDSHAKE_AEAD, PakeRole,
};
use crate::mac;

const HASH_SIZE: usize = 32;

type Key = [u8; DERIVED_KEY_SIZE];

/// Zeroized on drop (Kotlin calls `clear()` explicitly).
pub struct PairingSessionKeys {
    pub confirm_initiator: Key,
    pub confirm_acceptor: Key,
    pub handshake_aead: Key,
    pub receipt: Key,
}

impl Drop for PairingSessionKeys {
    fn drop(&mut self) {
        self.confirm_initiator.zeroize();
        self.confirm_acceptor.zeroize();
        self.handshake_aead.zeroize();
        self.receipt.zeroize();
    }
}

pub(crate) fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    mac::hmac_sha256(key, &[data])
}

pub(crate) fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    if salt.is_empty() {
        hmac_sha256(&[0; HASH_SIZE], ikm)
    } else {
        hmac_sha256(salt, ikm)
    }
}

pub(crate) fn hkdf_expand(prk: &[u8], info: &[u8], length: usize) -> Vec<u8> {
    assert!(
        (1..=255 * HASH_SIZE).contains(&length),
        "invalid HKDF output length: {length}"
    );
    let mut output = Vec::with_capacity(length);
    // T(0) is empty; every later T(i) overwrites the same zeroized buffer.
    let mut previous = Zeroizing::new([0u8; HASH_SIZE]);
    let mut block_index: u8 = 1;
    while output.len() < length {
        let previous_block: &[u8] = if block_index == 1 { &[] } else { &*previous };
        *previous = mac::hmac_sha256(prk, &[previous_block, info, &[block_index]]);
        let take = (length - output.len()).min(HASH_SIZE);
        output.extend_from_slice(&previous[..take]);
        block_index = block_index.wrapping_add(1);
    }
    output
}

pub fn derive_session_keys(
    transcript_hash: &[u8],
    pake_shared_secret: &[u8],
) -> PairingSessionKeys {
    let prk = Zeroizing::new(hkdf_extract(transcript_hash, pake_shared_secret));
    PairingSessionKeys {
        confirm_initiator: expand_label(prk.as_slice(), LABEL_CONFIRM_INITIATOR),
        confirm_acceptor: expand_label(prk.as_slice(), LABEL_CONFIRM_ACCEPTOR),
        handshake_aead: expand_label(prk.as_slice(), LABEL_HANDSHAKE_AEAD),
        receipt: expand_label(prk.as_slice(), LABEL_COMMIT_RECEIPT),
    }
}

fn expand_label(prk: &[u8], label: &str) -> Key {
    let mut okm = hkdf_expand(prk, label.as_bytes(), DERIVED_KEY_SIZE);
    let key = okm
        .as_slice()
        .try_into()
        .expect("expanded to DERIVED_KEY_SIZE");
    okm.zeroize();
    key
}

pub fn initiator_confirmation(keys: &PairingSessionKeys, transcript_hash: &[u8]) -> [u8; 32] {
    mac_with_context(
        &keys.confirm_initiator,
        transcript_hash,
        CONTEXT_INITIATOR_CONFIRM,
    )
}

pub fn acceptor_confirmation(keys: &PairingSessionKeys, transcript_hash: &[u8]) -> [u8; 32] {
    mac_with_context(
        &keys.confirm_acceptor,
        transcript_hash,
        CONTEXT_ACCEPTOR_CONFIRM,
    )
}

pub fn commit_mac(keys: &PairingSessionKeys, transcript_hash: &[u8]) -> [u8; 32] {
    mac_with_context(&keys.receipt, transcript_hash, CONTEXT_INITIATOR_COMMIT)
}

pub fn receipt_mac(keys: &PairingSessionKeys, transcript_hash: &[u8]) -> [u8; 32] {
    mac_with_context(&keys.receipt, transcript_hash, CONTEXT_ACCEPTOR_COMMIT_ACK)
}

fn mac_with_context(key: &[u8], transcript_hash: &[u8], context: &str) -> [u8; 32] {
    mac::hmac_sha256(key, &[transcript_hash, context.as_bytes()])
}

/// Payload signed by a peer's long-term identity signing key.
pub fn identity_signature_payload(role: PakeRole, transcript_hash: &[u8]) -> Vec<u8> {
    let context = match role {
        PakeRole::Initiator => CONTEXT_INITIATOR_IDENTITY,
        PakeRole::Acceptor => CONTEXT_ACCEPTOR_IDENTITY,
    };
    [transcript_hash, context.as_bytes()].concat()
}

/// Constant-time comparison for MACs and confirmation values.
pub fn constant_time_equals(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::pairing::unhex;

    const TRANSCRIPT_HASH: [u8; 32] = [0x42; 32];
    const PAKE_SHARED_SECRET: [u8; 32] = [0x24; 32];

    fn all(keys: &PairingSessionKeys) -> [Key; 4] {
        [
            keys.confirm_initiator,
            keys.confirm_acceptor,
            keys.handshake_aead,
            keys.receipt,
        ]
    }

    #[test]
    fn derived_keys_are_independent_per_label() {
        let keys = derive_session_keys(&TRANSCRIPT_HASH, &PAKE_SHARED_SECRET);
        assert_eq!(all(&keys).iter().collect::<HashSet<_>>().len(), 4);
    }

    #[test]
    fn derivation_is_deterministic() {
        let a = derive_session_keys(&TRANSCRIPT_HASH, &PAKE_SHARED_SECRET);
        let b = derive_session_keys(&TRANSCRIPT_HASH, &PAKE_SHARED_SECRET);
        assert_eq!(all(&a), all(&b));
    }

    #[test]
    fn different_transcript_or_secret_changes_all_keys() {
        let base = derive_session_keys(&TRANSCRIPT_HASH, &PAKE_SHARED_SECRET);
        let other_transcript = derive_session_keys(&[0x43; 32], &PAKE_SHARED_SECRET);
        let other_secret = derive_session_keys(&TRANSCRIPT_HASH, &[0x25; 32]);
        for other in [&other_transcript, &other_secret] {
            for (a, b) in all(&base).iter().zip(all(other).iter()) {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn confirmation_macs_differ_by_role_and_context() {
        let keys = derive_session_keys(&TRANSCRIPT_HASH, &PAKE_SHARED_SECRET);
        let macs: HashSet<[u8; 32]> = [
            initiator_confirmation(&keys, &TRANSCRIPT_HASH),
            acceptor_confirmation(&keys, &TRANSCRIPT_HASH),
            commit_mac(&keys, &TRANSCRIPT_HASH),
            receipt_mac(&keys, &TRANSCRIPT_HASH),
        ]
        .into();
        assert_eq!(macs.len(), 4);
    }

    #[test]
    fn identity_signature_payload_is_role_specific() {
        let initiator = identity_signature_payload(PakeRole::Initiator, &TRANSCRIPT_HASH);
        let acceptor = identity_signature_payload(PakeRole::Acceptor, &TRANSCRIPT_HASH);
        assert_ne!(initiator, acceptor);
        assert_eq!(&initiator[..32], &TRANSCRIPT_HASH);
    }

    #[test]
    fn constant_time_equals_compares_content_and_length() {
        let a = [0x01; 32];
        let mut c = [0x01; 32];
        c[31] = 0x02;
        assert!(constant_time_equals(&a, &[0x01; 32]));
        assert!(!constant_time_equals(&a, &c));
        assert!(!constant_time_equals(&a, &[0x01; 31]));
    }

    #[test]
    fn hkdf_expand_length_bounds() {
        let prk = [0x01; 32];
        assert_eq!(hkdf_expand(&prk, b"info", 1).len(), 1);
        assert_eq!(
            hkdf_expand(&prk, b"info", 255 * HASH_SIZE).len(),
            255 * HASH_SIZE
        );
        // The first block of a long output equals a one-block output.
        assert_eq!(
            hkdf_expand(&prk, b"info", 64)[..32],
            hkdf_expand(&prk, b"info", 32)[..]
        );
    }

    #[test]
    #[should_panic(expected = "invalid HKDF output length")]
    fn hkdf_expand_rejects_zero_length() {
        hkdf_expand(&[0x01; 32], &[], 0);
    }

    #[test]
    #[should_panic(expected = "invalid HKDF output length")]
    fn hkdf_expand_rejects_too_long() {
        hkdf_expand(&[0x01; 32], &[], 255 * HASH_SIZE + 1);
    }

    // RFC 5869 Appendix A (Kotlin `HkdfTest`).

    #[test]
    fn rfc5869_case1() {
        let prk = hkdf_extract(&unhex("000102030405060708090a0b0c"), &[0x0b; 22]);
        assert_eq!(
            prk.to_vec(),
            unhex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5")
        );
        assert_eq!(
            hkdf_expand(&prk, &unhex("f0f1f2f3f4f5f6f7f8f9"), 42),
            unhex(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
            )
        );
    }

    #[test]
    fn rfc5869_case2_long_inputs() {
        let ikm: Vec<u8> = (0..80).collect();
        let salt: Vec<u8> = (0x60..0x60 + 80).collect();
        let info: Vec<u8> = (0xb0..=0xff).collect();
        let prk = hkdf_extract(&salt, &ikm);
        assert_eq!(
            prk.to_vec(),
            unhex("06a6b88c5853361a06104c9ceb35b45cef760014904671014a193f40c15fc244")
        );
        assert_eq!(
            hkdf_expand(&prk, &info, 82),
            unhex(
                "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c\
                 59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71\
                 cc30c58179ec3e87c14c01d5c1f3434f1d87"
            )
        );
    }

    #[test]
    fn rfc5869_case3_empty_salt_and_info() {
        let prk = hkdf_extract(&[], &[0x0b; 22]);
        assert_eq!(
            prk.to_vec(),
            unhex("19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04")
        );
        assert_eq!(
            hkdf_expand(&prk, &[], 42),
            unhex(
                "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
            )
        );
    }
}
