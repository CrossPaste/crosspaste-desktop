//! Port of Kotlin `PairingKeyFingerprint`: the signing-key fingerprint.
//!
//! [`of`] is the full SHA-256 hex (64 chars), the canonical identity for session
//! deduplication and every security comparison. [`display`] is a short prefix for the UI only;
//! with 32 bits of collision resistance it must never gate a security decision.

use sha2::{Digest, Sha256};

pub const DISPLAY_LENGTH: usize = 8;

pub fn sha256(sign_public_key: &[u8]) -> [u8; 32] {
    Sha256::digest(sign_public_key).into()
}

pub fn of(sign_public_key: &[u8]) -> String {
    sha256(sign_public_key)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The first [`DISPLAY_LENGTH`] characters (Kotlin `take`), or the whole string if shorter.
pub fn display(fingerprint: &str) -> &str {
    match fingerprint.char_indices().nth(DISPLAY_LENGTH) {
        Some((end, _)) => &fingerprint[..end],
        None => fingerprint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_fingerprint_is_full_sha256() {
        let fingerprint = of(&[1; 32]);
        assert_eq!(fingerprint.len(), 64);
        assert!(
            fingerprint
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_eq!(fingerprint, of(&[1; 32]));
        assert_ne!(fingerprint, of(&[2; 32]));
    }

    #[test]
    fn display_is_short_prefix_of_canonical() {
        let fingerprint = of(&[1; 32]);
        let shown = display(&fingerprint);
        assert_eq!(shown.len(), DISPLAY_LENGTH);
        assert!(fingerprint.starts_with(shown));
    }

    #[test]
    fn display_counts_characters_like_kotlin_take() {
        assert_eq!(display("äöüßéèêëxyz"), "äöüßéèêë");
        assert_eq!(display("abc"), "abc");
    }
}
