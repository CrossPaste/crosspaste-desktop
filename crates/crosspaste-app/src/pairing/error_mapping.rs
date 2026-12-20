//! Port of Kotlin `PairingV3ErrorMapping`: bridges the protocol-level `PairingV3ErrorCode` to the
//! transport-level `StandardErrorCode` carried by `FailResponse`. The two enums use identical
//! entry names; a test locks the 1:1 mapping.

use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode::{self, *};
use crosspaste_core::exception::StandardErrorCode;

pub fn to_standard_error_code(code: PairingV3ErrorCode) -> StandardErrorCode {
    match code {
        PairingDisabled => StandardErrorCode::PAIRING_DISABLED,
        PairingVersionUnsupported => StandardErrorCode::PAIRING_VERSION_UNSUPPORTED,
        PairingCiphersuiteUnsupported => StandardErrorCode::PAIRING_CIPHERSUITE_UNSUPPORTED,
        PairingCapacityExceeded => StandardErrorCode::PAIRING_CAPACITY_EXCEEDED,
        PairingRateLimited => StandardErrorCode::PAIRING_RATE_LIMITED,
        PairingSessionNotFound => StandardErrorCode::PAIRING_SESSION_NOT_FOUND,
        PairingSessionExpired => StandardErrorCode::PAIRING_SESSION_EXPIRED,
        PairingSessionConsumed => StandardErrorCode::PAIRING_SESSION_CONSUMED,
        PairingPinExpired => StandardErrorCode::PAIRING_PIN_EXPIRED,
        PairingProofInvalid => StandardErrorCode::PAIRING_PROOF_INVALID,
        PairingTranscriptMismatch => StandardErrorCode::PAIRING_TRANSCRIPT_MISMATCH,
        PairingIdentityInvalid => StandardErrorCode::PAIRING_IDENTITY_INVALID,
        PairingInvalidState => StandardErrorCode::PAIRING_INVALID_STATE,
        PairingRejected => StandardErrorCode::PAIRING_REJECTED,
        PairingCancelled => StandardErrorCode::PAIRING_CANCELLED,
    }
}

/// Reverse mapping for client-side typed error handling. `None` for non-v3 codes.
pub fn pairing_v3_error_code_of(transport_code: i32) -> Option<PairingV3ErrorCode> {
    let standard = StandardErrorCode::from_code(transport_code)?;
    ALL.iter()
        .copied()
        .find(|&code| to_standard_error_code(code) == standard)
}

const ALL: [PairingV3ErrorCode; 15] = [
    PairingDisabled,
    PairingVersionUnsupported,
    PairingCiphersuiteUnsupported,
    PairingCapacityExceeded,
    PairingRateLimited,
    PairingSessionNotFound,
    PairingSessionExpired,
    PairingSessionConsumed,
    PairingPinExpired,
    PairingProofInvalid,
    PairingTranscriptMismatch,
    PairingIdentityInvalid,
    PairingInvalidState,
    PairingRejected,
    PairingCancelled,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every protocol error code maps 1:1 onto the transport code of the same name.
    #[test]
    fn every_pairing_error_code_round_trips() {
        for code in ALL {
            let standard = to_standard_error_code(code);
            assert_eq!(serde_json::to_value(code).unwrap(), standard.name());
            assert_eq!(pairing_v3_error_code_of(standard.code()), Some(code));
        }
    }

    #[test]
    fn non_pairing_code_maps_to_none() {
        assert_eq!(pairing_v3_error_code_of(0), None);
        assert_eq!(pairing_v3_error_code_of(1001), None);
    }
}
