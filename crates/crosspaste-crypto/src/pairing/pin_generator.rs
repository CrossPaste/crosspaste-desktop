//! Port of Kotlin `PairingPinGenerator`: the device-bound six-digit PIN for one token
//! generation.
//!
//! `PIN = UniformDecimal6(HMAC-SHA256(R, pinContext || counter))`, where `R` is a fresh
//! 256-bit secret per generation. The 32-byte material is scanned in big-endian u32 windows;
//! a window below `floor(2^32 / 10^6) * 10^6` is accepted, and if all eight are rejected the
//! counter increments. The result is uniform over 000000..999999 and keeps leading zeros.

use zeroize::{Zeroize, Zeroizing};

use super::key_schedule::hmac_sha256;
use super::{PIN_LENGTH, PIN_SECRET_SIZE};

const PIN_SPACE: u64 = 1_000_000;
const REJECTION_BOUND: u64 = (1 << 32) / PIN_SPACE * PIN_SPACE;

/// # Panics
///
/// If `secret` is not [`PIN_SECRET_SIZE`] bytes. The secret is generated locally by the
/// acceptor for each token generation and never comes from the network.
pub fn derive_pin(secret: &[u8], pin_context: &[u8]) -> Zeroizing<String> {
    assert_eq!(
        secret.len(),
        PIN_SECRET_SIZE,
        "pin secret must be {PIN_SECRET_SIZE} bytes"
    );
    let mut counter: u32 = 0;
    loop {
        let mut material = hmac_sha256(secret, &[pin_context, &counter.to_be_bytes()].concat());
        let pin = uniform_decimal6(&material);
        material.zeroize();
        if let Some(pin) = pin {
            return format_pin(pin);
        }
        counter += 1;
    }
}

fn uniform_decimal6(material: &[u8]) -> Option<u32> {
    material
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&w| u64::from(u32::from_be_bytes(w)))
        .find(|&value| value < REJECTION_BOUND)
        .map(|value| (value % PIN_SPACE) as u32)
}

fn format_pin(pin: u32) -> Zeroizing<String> {
    assert!(u64::from(pin) < PIN_SPACE, "pin out of range: {pin}");
    Zeroizing::new(format!("{pin:0width$}", width = PIN_LENGTH))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::pairing::transcript_codec::encode_pin_context;
    use crate::pairing::{SESSION_ID_SIZE, unhex};

    #[test]
    fn format_pin_preserves_leading_zeros() {
        assert_eq!(*format_pin(0), "000000");
        assert_eq!(*format_pin(42), "000042");
        assert_eq!(*format_pin(999_999), "999999");
        assert_eq!(*format_pin(100_000), "100000");
    }

    #[test]
    fn uniform_decimal6_accepts_below_rejection_bound() {
        // 0xFFF13D7F = 4_293_999_999 is the largest accepted window.
        let mut accepted = unhex("fff13d7f");
        accepted.extend_from_slice(&[0; 28]);
        assert_eq!(uniform_decimal6(&accepted), Some(999_999));
        assert_eq!(uniform_decimal6(&[0; 32]), Some(0));
    }

    #[test]
    fn uniform_decimal6_rejects_above_bound_and_uses_next_window() {
        let mut material = unhex("fff13d8000000007");
        material.extend_from_slice(&[0; 24]);
        assert_eq!(uniform_decimal6(&material), Some(7));
    }

    #[test]
    fn uniform_decimal6_all_windows_rejected() {
        assert_eq!(uniform_decimal6(&[0xFF; 32]), None);
    }

    fn context(session_byte: u8) -> Vec<u8> {
        encode_pin_context(
            &[session_byte; SESSION_ID_SIZE],
            1,
            "acceptor-app",
            "initiator-app",
            &[2; 8],
            &[3; 8],
            &[4; 8],
            &[5; 8],
        )
    }

    fn secret() -> Vec<u8> {
        (0..PIN_SECRET_SIZE as u8).collect()
    }

    #[test]
    fn derive_pin_is_deterministic_and_six_digits() {
        let pin1 = derive_pin(&secret(), &context(1));
        let pin2 = derive_pin(&secret(), &context(1));
        assert_eq!(pin1.len(), PIN_LENGTH);
        assert_eq!(pin1, pin2);
        assert!(pin1.bytes().all(|c| c.is_ascii_digit()));
    }

    #[test]
    #[should_panic(expected = "pin secret must be 32 bytes")]
    fn derive_pin_rejects_wrong_secret_length() {
        derive_pin(&[0; 31], &context(1));
    }

    #[test]
    fn different_context_produces_different_pins() {
        let pins: HashSet<String> = (0..10)
            .map(|i| derive_pin(&secret(), &context(i)).to_string())
            .collect();
        assert!(pins.len() > 1);
    }
}
