//! Canonical cryptographic bindings for Protocol v4 TLS certificate pinning:
//! - 2-step existing-peer TLS certificate bootstrap authenticated by [`SecureMessageProcessor`]
//!   (ECDH + HKDF-SHA256 + HMAC-SHA256) so v3-paired devices upgrade seamlessly without re-pairing.
//! - QR pairing (`/sync/trust`) client TLS SPKI signature binding.
//! - Pairing v3 transcript capability encoding for mTLS channel binding.

use p256::{PublicKey, SecretKey};

use crate::message::SecureMessageProcessor;
use crate::pairing::CanonicalWriter;
use crate::signature::{sign_data, verify_data};
use crate::tls_identity::{
    SPKI_SHA256_LEN, SpkiSha256, format_spki_sha256_hex, parse_spki_sha256_hex,
};

/// Domain separator for existing-peer TLS certificate bootstrap HMACs.
pub const TLS_BOOTSTRAP_DOMAIN: &str = "crosspaste-tls-bootstrap-v4";
/// Role tag for the initiator's bootstrap confirmation MAC.
pub const TLS_BOOTSTRAP_ROLE_CLIENT: &str = "client-confirm";
/// Role tag for the responder's bootstrap confirmation MAC.
pub const TLS_BOOTSTRAP_ROLE_SERVER: &str = "server-confirm";
/// Byte length of the single-use bootstrap challenge identifier.
pub const TLS_BOOTSTRAP_CHALLENGE_ID_SIZE: usize = 16;
/// Byte length of the client and server bootstrap nonces.
pub const TLS_BOOTSTRAP_NONCE_SIZE: usize = 32;

/// Domain separator for QR `/sync/trust` client TLS certificate binding signatures.
pub const QR_TLS_BINDING_DOMAIN: &str = "crosspaste-qr-tls-v4";

/// Prefix for the Pairing v3 `negotiated_capabilities` entry carrying both peers' TLS SPKI
/// SHA-256 fingerprints (`tls_mtls_v4:<initiator_hex>:<acceptor_hex>`).
pub const PAIRING_V3_TLS_CAPABILITY_PREFIX: &str = "tls_mtls_v4:";

/// All fields bound into a 2-step existing-peer TLS certificate bootstrap confirmation MAC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsBootstrapTranscript<'a> {
    pub initiator_app_instance_id: &'a str,
    pub responder_app_instance_id: &'a str,
    pub client_spki_sha256: &'a SpkiSha256,
    pub server_spki_sha256: &'a SpkiSha256,
    pub challenge_id: &'a [u8],
    pub client_nonce: &'a [u8],
    pub server_nonce: &'a [u8],
}

/// Encodes the canonical bootstrap MAC input for `role` (`client-confirm` or `server-confirm`).
pub fn bootstrap_mac_payload(role: &str, transcript: &TlsBootstrapTranscript<'_>) -> Vec<u8> {
    CanonicalWriter::new(TLS_BOOTSTRAP_DOMAIN)
        .string(1, role)
        .string(2, transcript.initiator_app_instance_id)
        .string(3, transcript.responder_app_instance_id)
        .bytes(4, transcript.client_spki_sha256)
        .bytes(5, transcript.server_spki_sha256)
        .bytes(6, transcript.challenge_id)
        .bytes(7, transcript.client_nonce)
        .bytes(8, transcript.server_nonce)
        .build()
}

/// Computes the initiator's 32-byte `PeerAuthenticator` HMAC over `transcript`.
pub fn compute_client_bootstrap_mac(
    processor: &SecureMessageProcessor,
    transcript: &TlsBootstrapTranscript<'_>,
) -> [u8; 32] {
    processor.authentication_code(&bootstrap_mac_payload(
        TLS_BOOTSTRAP_ROLE_CLIENT,
        transcript,
    ))
}

/// Verifies the initiator's `PeerAuthenticator` HMAC over `transcript` in constant time.
pub fn verify_client_bootstrap_mac(
    processor: &SecureMessageProcessor,
    transcript: &TlsBootstrapTranscript<'_>,
    mac: &[u8],
) -> bool {
    processor.verify_authentication(
        &bootstrap_mac_payload(TLS_BOOTSTRAP_ROLE_CLIENT, transcript),
        mac,
    )
}

/// Computes the responder's 32-byte `PeerAuthenticator` HMAC over `transcript`.
pub fn compute_server_bootstrap_mac(
    processor: &SecureMessageProcessor,
    transcript: &TlsBootstrapTranscript<'_>,
) -> [u8; 32] {
    processor.authentication_code(&bootstrap_mac_payload(
        TLS_BOOTSTRAP_ROLE_SERVER,
        transcript,
    ))
}

/// Verifies the responder's `PeerAuthenticator` HMAC over `transcript` in constant time.
pub fn verify_server_bootstrap_mac(
    processor: &SecureMessageProcessor,
    transcript: &TlsBootstrapTranscript<'_>,
    mac: &[u8],
) -> bool {
    processor.verify_authentication(
        &bootstrap_mac_payload(TLS_BOOTSTRAP_ROLE_SERVER, transcript),
        mac,
    )
}

/// Encodes the canonical payload signed by a QR pairing client to bind its TLS SPKI fingerprint
/// to the live QR bearer token and request timestamp.
pub fn qr_tls_binding_payload(
    token: i32,
    timestamp: i64,
    client_spki_sha256: &SpkiSha256,
) -> Vec<u8> {
    CanonicalWriter::new(QR_TLS_BINDING_DOMAIN)
        .int(1, token)
        .long(2, timestamp)
        .bytes(3, client_spki_sha256)
        .build()
}

/// Signs the QR `/sync/trust` client TLS SPKI binding with the client's ECDSA signing key.
pub fn sign_qr_tls_binding(
    sign_secret: &SecretKey,
    token: i32,
    timestamp: i64,
    client_spki_sha256: &SpkiSha256,
) -> Vec<u8> {
    sign_data(
        sign_secret,
        &qr_tls_binding_payload(token, timestamp, client_spki_sha256),
    )
}

/// Verifies the QR `/sync/trust` client TLS SPKI binding signature.
pub fn verify_qr_tls_binding(
    sign_public: &PublicKey,
    token: i32,
    timestamp: i64,
    client_spki_sha256: &SpkiSha256,
    signature: &[u8],
) -> bool {
    verify_data(
        sign_public,
        signature,
        &qr_tls_binding_payload(token, timestamp, client_spki_sha256),
    )
}

/// Formats the Pairing v3 `negotiated_capabilities` capability string that binds both peers'
/// TLS certificate SPKI SHA-256 fingerprints into the PAKE transcript hash and signatures.
pub fn pairing_v3_tls_capability(
    initiator_spki: &SpkiSha256,
    acceptor_spki: &SpkiSha256,
) -> String {
    format!(
        "{PAIRING_V3_TLS_CAPABILITY_PREFIX}{}:{}",
        format_spki_sha256_hex(initiator_spki),
        format_spki_sha256_hex(acceptor_spki)
    )
}

/// Parses a Pairing v3 TLS channel-binding capability string back into
/// `(initiator_spki_sha256, acceptor_spki_sha256)`.
pub fn parse_pairing_v3_tls_capability(capability: &str) -> Option<(SpkiSha256, SpkiSha256)> {
    let rest = capability.strip_prefix(PAIRING_V3_TLS_CAPABILITY_PREFIX)?;
    let (initiator_hex, acceptor_hex) = rest.split_once(':')?;
    // Enforce canonical lowercase hex so transcript strings are unique.
    let is_lower_hex = |s: &str| {
        s.len() == SPKI_SHA256_LEN * 2 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    if !is_lower_hex(initiator_hex) || !is_lower_hex(acceptor_hex) {
        return None;
    }
    Some((
        parse_spki_sha256_hex(initiator_hex).ok()?,
        parse_spki_sha256_hex(acceptor_hex).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EcKeyPair, SecureKeyPair, TlsIdentity};

    fn paired_processors() -> (SecureMessageProcessor, SecureMessageProcessor) {
        let client = SecureKeyPair::generate();
        let server = SecureKeyPair::generate();
        (
            SecureMessageProcessor::new(&client.crypt.secret, &server.crypt.public),
            SecureMessageProcessor::new(&server.crypt.secret, &client.crypt.public),
        )
    }

    #[test]
    fn bootstrap_macs_round_trip_and_bind_every_transcript_field() {
        let (client_proc, server_proc) = paired_processors();
        let client_tls = TlsIdentity::generate();
        let server_tls = TlsIdentity::generate();
        let challenge_id = [0x11u8; TLS_BOOTSTRAP_CHALLENGE_ID_SIZE];
        let client_nonce = [0x22u8; TLS_BOOTSTRAP_NONCE_SIZE];
        let server_nonce = [0x33u8; TLS_BOOTSTRAP_NONCE_SIZE];

        let transcript = TlsBootstrapTranscript {
            initiator_app_instance_id: "device-a",
            responder_app_instance_id: "device-b",
            client_spki_sha256: client_tls.spki_sha256(),
            server_spki_sha256: server_tls.spki_sha256(),
            challenge_id: &challenge_id,
            client_nonce: &client_nonce,
            server_nonce: &server_nonce,
        };

        let client_mac = compute_client_bootstrap_mac(&client_proc, &transcript);
        let server_mac = compute_server_bootstrap_mac(&server_proc, &transcript);
        assert_ne!(
            client_mac, server_mac,
            "client and server roles must be domain-separated"
        );
        assert!(verify_client_bootstrap_mac(
            &server_proc,
            &transcript,
            &client_mac
        ));
        assert!(verify_server_bootstrap_mac(
            &client_proc,
            &transcript,
            &server_mac
        ));
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &transcript,
            &server_mac
        ));
        assert!(!verify_server_bootstrap_mac(
            &client_proc,
            &transcript,
            &client_mac
        ));

        // MITM presenting a different server or client certificate fails verification.
        let mitm_tls = TlsIdentity::generate();
        let mitm_server = TlsBootstrapTranscript {
            server_spki_sha256: mitm_tls.spki_sha256(),
            ..transcript
        };
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &mitm_server,
            &client_mac
        ));
        let mitm_client = TlsBootstrapTranscript {
            client_spki_sha256: mitm_tls.spki_sha256(),
            ..transcript
        };
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &mitm_client,
            &client_mac
        ));

        // Tampering with peer IDs, challenge ID, or either nonce fails verification.
        let wrong_initiator = TlsBootstrapTranscript {
            initiator_app_instance_id: "device-x",
            ..transcript
        };
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &wrong_initiator,
            &client_mac
        ));
        let wrong_responder = TlsBootstrapTranscript {
            responder_app_instance_id: "device-y",
            ..transcript
        };
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &wrong_responder,
            &client_mac
        ));
        let mut bad_challenge = challenge_id;
        bad_challenge[0] ^= 0xFF;
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &TlsBootstrapTranscript {
                challenge_id: &bad_challenge,
                ..transcript
            },
            &client_mac
        ));
        let mut bad_client_nonce = client_nonce;
        bad_client_nonce[0] ^= 0xFF;
        assert!(!verify_client_bootstrap_mac(
            &server_proc,
            &TlsBootstrapTranscript {
                client_nonce: &bad_client_nonce,
                ..transcript
            },
            &client_mac
        ));
        let mut bad_server_nonce = server_nonce;
        bad_server_nonce[0] ^= 0xFF;
        assert!(!verify_server_bootstrap_mac(
            &client_proc,
            &TlsBootstrapTranscript {
                server_nonce: &bad_server_nonce,
                ..transcript
            },
            &server_mac
        ));

        // Unrelated pairing keys fail verification.
        let (other_proc, _) = paired_processors();
        assert!(!verify_client_bootstrap_mac(
            &other_proc,
            &transcript,
            &client_mac
        ));
    }

    #[test]
    fn qr_tls_binding_signature_binds_token_timestamp_and_spki() {
        let sign_key = EcKeyPair::generate();
        let other_key = EcKeyPair::generate();
        let spki = *TlsIdentity::generate().spki_sha256();
        let other_spki = *TlsIdentity::generate().spki_sha256();
        let token = 420_619;
        let timestamp = 1_765_000_000_000;

        let sig = sign_qr_tls_binding(&sign_key.secret, token, timestamp, &spki);
        assert!(verify_qr_tls_binding(
            &sign_key.public,
            token,
            timestamp,
            &spki,
            &sig
        ));
        assert!(!verify_qr_tls_binding(
            &other_key.public,
            token,
            timestamp,
            &spki,
            &sig
        ));
        assert!(!verify_qr_tls_binding(
            &sign_key.public,
            token + 1,
            timestamp,
            &spki,
            &sig
        ));
        assert!(!verify_qr_tls_binding(
            &sign_key.public,
            token,
            timestamp + 1,
            &spki,
            &sig
        ));
        assert!(!verify_qr_tls_binding(
            &sign_key.public,
            token,
            timestamp,
            &other_spki,
            &sig
        ));
    }

    #[test]
    fn pairing_v3_tls_capability_round_trips_and_enforces_canonical_lowercase() {
        let init = [0xABu8; SPKI_SHA256_LEN];
        let acc = [0x01u8; SPKI_SHA256_LEN];
        let cap = pairing_v3_tls_capability(&init, &acc);
        assert!(cap.starts_with(PAIRING_V3_TLS_CAPABILITY_PREFIX));
        assert_eq!(parse_pairing_v3_tls_capability(&cap), Some((init, acc)));

        assert_eq!(
            parse_pairing_v3_tls_capability(&cap.to_ascii_uppercase()),
            None
        );
        assert_eq!(parse_pairing_v3_tls_capability("other:00:00"), None);
        assert_eq!(
            parse_pairing_v3_tls_capability(&format!("{cap}:extra")),
            None
        );
        assert_eq!(
            parse_pairing_v3_tls_capability("tls_mtls_v4:abcd:ef01"),
            None
        );
    }
}
