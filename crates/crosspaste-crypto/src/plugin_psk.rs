//! Domain-separated per-plugin peer pre-shared key (PSK) derivation.
//!
//! Derives a bilateral 32-byte symmetric PSK between two paired CrossPaste devices for a specific
//! plugin ID and context string from their long-term P-256 `crypt` ECDH shared secret.
//!
//! Security properties:
//! - Bilateral symmetry: peer A calling with `(local=A, peer=B)` and peer B calling with
//!   `(local=B, peer=A)` produce the exact same `psk` and `key_id` with zero round trips.
//! - Domain separation: distinct extract/expand labels ensure the derived PSK is cryptographically
//!   independent from `SecureMessageProcessor`'s `cipher_key` and `authentication_key`.
//! - Cross-plugin & context isolation: length-prefixed encoding prevents boundary collisions
//!   across `(plugin_id, id_lo, id_hi, context)`.
//! - Non-secret identifier: `key_id` is derived under its own domain prefix from the PRK rather
//!   than by hashing the raw PSK.

use std::fmt;

use p256::{PublicKey, SecretKey};
use zeroize::Zeroizing;

use crate::mac::hmac_sha256;

pub const PLUGIN_PSK_LEN: usize = 32;

const EXTRACT_SALT: &[u8] = b"crosspaste-plugin-psk-extract-v1";
const EXPAND_DOMAIN: &[u8] = b"crosspaste-plugin-psk-expand-v1";
const KEY_ID_DOMAIN: &[u8] = b"crosspaste-plugin-psk-key-id-v1";
const KEY_ID_BYTES: usize = 8;

/// Derived 32-byte plugin PSK material plus a non-secret 16-hex-character identifier.
pub struct PluginPeerPskMaterial {
    pub psk: Zeroizing<[u8; PLUGIN_PSK_LEN]>,
    pub key_id: String,
}

impl fmt::Debug for PluginPeerPskMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginPeerPskMaterial")
            .field("psk", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .finish()
    }
}

/// Derives a domain-separated 32-byte PSK and non-secret `key_id` for `(plugin_id, context)`
/// between `local_app_instance_id` and `peer_app_instance_id`.
pub fn derive_plugin_peer_psk(
    private_key: &SecretKey,
    peer_public_key: &PublicKey,
    plugin_id: &str,
    local_app_instance_id: &str,
    peer_app_instance_id: &str,
    context: &str,
) -> PluginPeerPskMaterial {
    let shared = private_key.diffie_hellman(peer_public_key);
    let prk = Zeroizing::new(hmac_sha256(
        EXTRACT_SALT,
        &[shared.raw_secret_bytes().as_slice()],
    ));

    let (id_lo, id_hi) = if local_app_instance_id <= peer_app_instance_id {
        (local_app_instance_id, peer_app_instance_id)
    } else {
        (peer_app_instance_id, local_app_instance_id)
    };

    let info = build_info(plugin_id, id_lo, id_hi, context);
    let psk = Zeroizing::new(hmac_sha256(prk.as_slice(), &[&info]));
    let kid_digest = hmac_sha256(prk.as_slice(), &[KEY_ID_DOMAIN, &info]);

    PluginPeerPskMaterial {
        psk,
        key_id: hex_encode(&kid_digest[..KEY_ID_BYTES]),
    }
}

fn build_info(plugin_id: &str, id_lo: &str, id_hi: &str, context: &str) -> Vec<u8> {
    let capacity = EXPAND_DOMAIN.len()
        + 4 * 4
        + plugin_id.len()
        + id_lo.len()
        + id_hi.len()
        + context.len()
        + 1;
    let mut info = Vec::with_capacity(capacity);
    info.extend_from_slice(EXPAND_DOMAIN);
    for field in [plugin_id, id_lo, id_hi, context] {
        let len = u32::try_from(field.len()).expect("plugin PSK info field fits in u32");
        info.extend_from_slice(&len.to_be_bytes());
        info.extend_from_slice(field.as_bytes());
    }
    info.push(0x01);
    info
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EcKeyPair, SecureMessageProcessor};

    #[test]
    fn derivation_is_bilaterally_symmetric_and_redacts_debug_output() {
        let a = EcKeyPair::generate();
        let b = EcKeyPair::generate();

        let from_a = derive_plugin_peer_psk(
            &a.secret,
            &b.public,
            "com.crosspaste.mouse",
            "device-a",
            "device-b",
            "default",
        );
        let from_b = derive_plugin_peer_psk(
            &b.secret,
            &a.public,
            "com.crosspaste.mouse",
            "device-b",
            "device-a",
            "default",
        );

        assert_eq!(*from_a.psk, *from_b.psk);
        assert_eq!(from_a.key_id, from_b.key_id);
        assert_eq!(from_a.key_id.len(), 16);
        assert!(
            from_a
                .key_id
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        );

        let debug = format!("{from_a:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(&hex_encode(from_a.psk.as_slice())));
    }

    #[test]
    fn derivation_is_domain_separated_from_secure_message_processor() {
        let a = EcKeyPair::generate();
        let b = EcKeyPair::generate();

        let derived = derive_plugin_peer_psk(
            &a.secret,
            &b.public,
            "com.crosspaste.mouse",
            "device-a",
            "device-b",
            "default",
        );

        // Must differ from the raw ECDH x-coordinate (`SecureMessageProcessor::cipher_key`)
        // and from `SecureMessageProcessor`'s HKDF authentication key.
        let shared = a.secret.diffie_hellman(&b.public);
        assert_ne!(derived.psk.as_slice(), shared.raw_secret_bytes().as_slice());

        let processor_extracted = Zeroizing::new(hmac_sha256(
            b"crosspaste-peer-auth-hkdf-v1",
            &[shared.raw_secret_bytes().as_slice()],
        ));
        let processor_auth_key = hmac_sha256(
            processor_extracted.as_slice(),
            &[b"crosspaste-peer-auth-key-v1", &[1]],
        );
        assert_ne!(*derived.psk, processor_auth_key);

        // Also ensure SecureMessageProcessor still operates independently.
        let processor = SecureMessageProcessor::new(&a.secret, &b.public);
        assert_ne!(
            derived.psk.as_slice(),
            processor.authentication_code(b"default").as_slice()
        );
    }

    #[test]
    fn derivation_isolates_plugins_and_contexts() {
        let a = EcKeyPair::generate();
        let b = EcKeyPair::generate();

        let mouse_default = derive_plugin_peer_psk(
            &a.secret,
            &b.public,
            "com.crosspaste.mouse",
            "device-a",
            "device-b",
            "default",
        );
        let other_plugin = derive_plugin_peer_psk(
            &a.secret,
            &b.public,
            "com.example.other",
            "device-a",
            "device-b",
            "default",
        );
        let mouse_control = derive_plugin_peer_psk(
            &a.secret,
            &b.public,
            "com.crosspaste.mouse",
            "device-a",
            "device-b",
            "control",
        );

        assert_ne!(*mouse_default.psk, *other_plugin.psk);
        assert_ne!(mouse_default.key_id, other_plugin.key_id);
        assert_ne!(*mouse_default.psk, *mouse_control.psk);
        assert_ne!(mouse_default.key_id, mouse_control.key_id);
    }

    #[test]
    fn length_prefixed_info_prevents_boundary_collisions() {
        let a = EcKeyPair::generate();
        let b = EcKeyPair::generate();

        // Collision attempt on (plugin_id, context): ("ab", "c") vs ("a", "bc").
        let left = derive_plugin_peer_psk(&a.secret, &b.public, "ab", "id-1", "id-2", "c");
        let right = derive_plugin_peer_psk(&a.secret, &b.public, "a", "id-1", "id-2", "bc");
        assert_ne!(*left.psk, *right.psk);
        assert_ne!(left.key_id, right.key_id);

        // Collision attempt on (id_lo, id_hi): ("aa", "b") vs ("a", "ab").
        let ids_left = derive_plugin_peer_psk(&a.secret, &b.public, "plug", "a", "ab", "ctx");
        let ids_right = derive_plugin_peer_psk(&a.secret, &b.public, "plug", "aa", "b", "ctx");
        assert_ne!(*ids_left.psk, *ids_right.psk);
        assert_ne!(ids_left.key_id, ids_right.key_id);
    }
}
