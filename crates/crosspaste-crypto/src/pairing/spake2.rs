//! Port of Kotlin `Spake2P256`, `Spake2PakeProvider`, and `PakeProvider.kt` (`PakeContext`,
//! `PakeSession`, `PakeException`): SPAKE2 over P-256, RFC 9382.
//!
//! Frozen contract (Kotlin `PakeProvider`):
//! 1. [`PakeRole::Initiator`] is RFC 9382 party A (constant M), [`PakeRole::Acceptor`] is
//!    party B (constant N). Plain SPAKE2 with distinct M and N; roles are never symmetrized.
//! 2. `w = OS2IP(HKDF-SHA256(salt = SHA-256(pinContext), IKM = UTF-8(pin),
//!    info = "CrossPaste-v3-SPAKE2-w", L = 48)) mod n`.
//! 3. The output is Ke, the first half of `SHA-256(TT)` with empty identities. The shared
//!    element K never leaves this module.
//! 4. Key confirmation is done by the application layer (the transcript-bound MACs).
//!
//! Kotlin routes every group operation through a per-platform `PakeEcOps` backend (OpenSSL,
//! noble). Rust has one backend, the RustCrypto `p256` arithmetic, used directly; no field or
//! point arithmetic is written here.

use std::fmt;

use p256::elliptic_curve::group::Group;
use p256::elliptic_curve::ops::Reduce;
use p256::elliptic_curve::sec1::{FromSec1Point, ToSec1Point};
use p256::elliptic_curve::{Field, PrimeField};
use p256::{AffinePoint, FieldBytes, ProjectivePoint, Scalar};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use super::key_schedule::{hkdf_expand, hkdf_extract};
use super::{
    CIPHERSUITE_SPAKE2_P256, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PakeRole,
    SESSION_ID_SIZE,
};

/// RFC 9382 §6 constant M for P-256, compressed SEC1.
pub const M_COMPRESSED_HEX: &str =
    "02886e2f97ace46e55ba9dd7242579f2993b64e16ef3dcab95afd497333d8fa12f";

/// RFC 9382 §6 constant N for P-256, compressed SEC1.
pub const N_COMPRESSED_HEX: &str =
    "03d8bbd6c639c62937b04d997f38c3770719c629d7014d49a24b4f98baa1292b49";

/// HKDF `info` for the PIN-to-`w` derivation.
pub const W_INFO: &str = "CrossPaste-v3-SPAKE2-w";

/// HKDF output length before reduction mod n.
pub const W_WIDE_LENGTH: usize = 48;

/// Ke length for the SHA-256 suite: the first half of `Hash(TT)` (RFC 9382 §4).
pub const KE_LENGTH: usize = 16;

/// A uncompressed SEC1 P-256 point, the PAKE share sent on the wire.
pub type PakeShare = [u8; PAKE_SHARE_SIZE];

/// Kotlin `PakeException`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakeError(&'static str);

impl fmt::Display for PakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PakeError {}

/// PAKE identity binding. `pin_context` is the complete output of
/// `transcript_codec::encode_pin_context`, used as is when mapping the PIN to `w`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakeContext {
    pub session_id: [u8; SESSION_ID_SIZE],
    pub initiator_app_instance_id: String,
    pub acceptor_app_instance_id: String,
    pub pin_context: Vec<u8>,
}

impl PakeContext {
    pub fn new(
        session_id: &[u8],
        initiator_app_instance_id: String,
        acceptor_app_instance_id: String,
        pin_context: Vec<u8>,
    ) -> Result<Self, PakeError> {
        let session_id = session_id
            .try_into()
            .map_err(|_| PakeError("session id must be 16 bytes"))?;
        if pin_context.is_empty() {
            return Err(PakeError("canonical PIN context must not be empty"));
        }
        Ok(Self {
            session_id,
            initiator_app_instance_id,
            acceptor_app_instance_id,
            pin_context,
        })
    }
}

pub struct Spake2PakeProvider {
    m: ProjectivePoint,
    n: ProjectivePoint,
}

impl Default for Spake2PakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Spake2PakeProvider {
    pub fn new() -> Self {
        Self {
            m: decode_constant(M_COMPRESSED_HEX),
            n: decode_constant(N_COMPRESSED_HEX),
        }
    }

    pub fn ciphersuite(&self) -> &'static str {
        CIPHERSUITE_SPAKE2_P256
    }

    /// Starts one PAKE session. `pin` is the low-entropy password (the six digits).
    pub fn create_session(
        &self,
        role: PakeRole,
        pin: &str,
        context: &PakeContext,
    ) -> Result<Spake2Session, PakeError> {
        let w = derive_w(pin.as_bytes(), &context.pin_context)?;
        Ok(self.session(role, w, random_scalar()))
    }

    /// pA = w*M + x*G (initiator) or pB = w*N + y*G (acceptor).
    fn session(&self, role: PakeRole, w: Scalar, private_scalar: Scalar) -> Spake2Session {
        let (own_constant, peer_constant) = match role {
            PakeRole::Initiator => (self.m, self.n),
            PakeRole::Acceptor => (self.n, self.m),
        };
        let mut share_point = own_constant * w + ProjectivePoint::GENERATOR * private_scalar;
        let local_share = encode_uncompressed(&share_point);
        share_point.zeroize();
        Spake2Session {
            role,
            w,
            private_scalar,
            local_share,
            peer_constant,
        }
    }
}

/// One SPAKE2 run. Secret scalars are zeroized on drop (Kotlin `destroy()`); ownership
/// replaces Kotlin's lifecycle state machine for concurrent `destroy` during derivation.
pub struct Spake2Session {
    role: PakeRole,
    w: Scalar,
    private_scalar: Scalar,
    local_share: PakeShare,
    /// N for the initiator, M for the acceptor: the constant stripped from the peer share.
    peer_constant: ProjectivePoint,
}

impl Drop for Spake2Session {
    fn drop(&mut self) {
        self.w.zeroize();
        self.private_scalar.zeroize();
    }
}

impl Spake2Session {
    /// The share to send to the peer.
    pub fn local_share(&self) -> PakeShare {
        self.local_share
    }

    /// Consumes the peer share and derives Ke. Fails when the share is not a canonical
    /// uncompressed P-256 point on the curve, or strips to the identity.
    pub fn derive_shared_secret(
        &self,
        peer_share: &[u8],
    ) -> Result<Zeroizing<[u8; KE_LENGTH]>, PakeError> {
        const NON_CANONICAL: PakeError =
            PakeError("SPAKE2 peer share must be a canonical uncompressed P-256 point");
        if peer_share.len() != PAKE_SHARE_SIZE || peer_share[0] != PAKE_SHARE_UNCOMPRESSED_PREFIX {
            return Err(NON_CANONICAL);
        }
        let peer_point: AffinePoint =
            AffinePoint::from_sec1_bytes(peer_share).map_err(|_| NON_CANONICAL)?;

        // K = h * privateScalar * (peerShare - w * peerConstant); h = 1 for P-256.
        let mut stripped = ProjectivePoint::from(peer_point) - self.peer_constant * self.w;
        if bool::from(stripped.is_identity()) {
            return Err(PakeError("SPAKE2 peer share strips to the identity"));
        }
        let mut k_point = stripped * self.private_scalar;
        stripped.zeroize();
        let k = Zeroizing::new(encode_uncompressed(&k_point));
        k_point.zeroize();

        let (pa, pb): (&[u8], &[u8]) = match self.role {
            PakeRole::Initiator => (&self.local_share, peer_share),
            PakeRole::Acceptor => (peer_share, &self.local_share),
        };
        let w = Zeroizing::new(self.w.to_bytes());
        let tt = build_transcript(&[], &[], pa, pb, k.as_slice(), &w);
        let mut digest: [u8; 32] = Sha256::digest(tt.as_slice()).into();
        let mut ke = Zeroizing::new([0u8; KE_LENGTH]);
        ke.copy_from_slice(&digest[..KE_LENGTH]);
        digest.zeroize();
        Ok(ke)
    }
}

/// `w = OS2IP(HKDF-SHA256(SHA-256(pinContext), pin, W_INFO, 48)) mod n`, never zero.
pub(super) fn derive_w(pin: &[u8], pin_context: &[u8]) -> Result<Scalar, PakeError> {
    let mut salt: [u8; 32] = Sha256::digest(pin_context).into();
    let prk = Zeroizing::new(hkdf_extract(&salt, pin));
    salt.zeroize();
    let wide = Zeroizing::new(hkdf_expand(
        prk.as_slice(),
        W_INFO.as_bytes(),
        W_WIDE_LENGTH,
    ));
    let w = reduce_wide(&wide);
    // w == 0 would drop the M/N binding; it needs an HKDF output that is a multiple of n.
    if bool::from(w.is_zero()) {
        return Err(PakeError("degenerate SPAKE2 w"));
    }
    Ok(w)
}

/// A 48-byte big-endian integer mod n, as `hi * 2^256 + lo` with library scalar arithmetic
/// (p256 only reduces 32-byte inputs). `2^256 mod n` is `(2^256 - 1) mod n + 1`.
fn reduce_wide(wide: &[u8]) -> Scalar {
    let (hi, lo) = wide.split_at(W_WIDE_LENGTH - 32);
    let mut hi_bytes = FieldBytes::default();
    hi_bytes[32 - hi.len()..].copy_from_slice(hi);
    let mut lo_bytes = FieldBytes::default();
    lo_bytes.copy_from_slice(lo);
    let two_pow_256 =
        <Scalar as Reduce<FieldBytes>>::reduce(&FieldBytes::from([0xFF; 32])) + Scalar::ONE;
    let w = <Scalar as Reduce<FieldBytes>>::reduce(&hi_bytes) * two_pow_256
        + <Scalar as Reduce<FieldBytes>>::reduce(&lo_bytes);
    hi_bytes.zeroize();
    lo_bytes.zeroize();
    w
}

/// A uniformly random scalar in `[1, n)`.
fn random_scalar() -> Scalar {
    loop {
        let mut bytes = FieldBytes::default();
        getrandom::fill(&mut bytes).expect("system random source is available");
        let scalar: Option<Scalar> = Scalar::from_repr(bytes).into();
        bytes.zeroize();
        if let Some(scalar) = scalar.filter(|s| !bool::from(s.is_zero())) {
            return scalar;
        }
    }
}

fn decode_constant(hex: &str) -> ProjectivePoint {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("constant is hex"))
        .collect();
    let point = AffinePoint::from_sec1_bytes(&bytes).expect("RFC 9382 constant is on P-256");
    point.into()
}

fn encode_uncompressed(point: &ProjectivePoint) -> PakeShare {
    point
        .to_affine()
        .to_sec1_point(false)
        .as_bytes()
        .try_into()
        .expect("uncompressed P-256 point is 65 bytes")
}

/// RFC 9382 §3.3: `TT = len(A)||A || len(B)||B || len(pA)||pA || len(pB)||pB || len(K)||K ||
/// len(w)||w`, each length an 8-byte little-endian integer.
fn build_transcript(
    a: &[u8],
    b: &[u8],
    pa: &[u8],
    pb: &[u8],
    k: &[u8],
    w: &[u8],
) -> Zeroizing<Vec<u8>> {
    let fields = [a, b, pa, pb, k, w];
    let mut out = Zeroizing::new(Vec::with_capacity(fields.iter().map(|f| 8 + f.len()).sum()));
    for field in fields {
        out.extend_from_slice(&(field.len() as u64).to_le_bytes());
        out.extend_from_slice(field);
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::pairing::key_schedule::{
        acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
        initiator_confirmation, receipt_mac,
    };
    use crate::pairing::transcript_codec::{encode_pin_context, transcript_hash};
    use crate::pairing::{
        CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, PROTOCOL_VERSION, PairingSessionKeys,
        PairingTranscript, hex, unhex,
    };

    fn scalar(hex: &str) -> Scalar {
        Option::from(Scalar::from_repr(
            FieldBytes::try_from(unhex(hex).as_slice()).unwrap(),
        ))
        .unwrap()
    }

    fn point(bytes: &[u8]) -> ProjectivePoint {
        AffinePoint::from_sec1_bytes(bytes).unwrap().into()
    }

    // RFC 9382 Appendix B (Kotlin `AbstractSpake2Rfc9382VectorTest`).

    const W1: &str = "2ee57912099d31560b3a44b1184b9b4866e904c49d12ac5042c97dca461b1a5f";
    const X1: &str = "43dd0fd7215bdcb482879fca3220c6a968e66d70b1356cac18bb26c84a78d729";
    const Y1: &str = "dcb60106f276b02606d8ef0a328c02e4b629f84f89786af5befb0bc75b6e66be";

    #[test]
    fn rfc9382_vector_with_server_and_client_identities() {
        let provider = Spake2PakeProvider::new();
        let (w, x, y) = (scalar(W1), scalar(X1), scalar(Y1));
        let initiator = provider.session(PakeRole::Initiator, w, x);
        let acceptor = provider.session(PakeRole::Acceptor, w, y);
        let (pa, pb) = (initiator.local_share(), acceptor.local_share());
        assert_eq!(
            hex(&pa),
            "04a56fa807caaa53a4d28dbb9853b9815c61a411118a6fe516a8798434751470f9\
             010153ac33d0d5f2047ffdb1a3e42c9b4e6be662766e1eeb4116988ede5f912c"
        );
        assert_eq!(
            hex(&pb),
            "0406557e482bd03097ad0cbaa5df82115460d951e3451962f1eaf4367a420676d0\
             9857ccbc522686c83d1852abfa8ed6e4a1155cf8f1543ceca528afb591a1e0b7"
        );

        // A: K = x*(pB - w*N); B: K = y*(pA - w*M). They must match.
        let ka = encode_uncompressed(&((point(&pb) - provider.n * w) * x));
        let kb = encode_uncompressed(&((point(&pa) - provider.m * w) * y));
        assert_eq!(
            hex(&ka),
            "0412af7e89717850671913e6b469ace67bd90a4df8ce45c2af19010175e37eed69\
             f75897996d539356e2fa6a406d528501f907e04d97515fbe83db277b715d3325"
        );
        assert_eq!(ka, kb);

        let tt = build_transcript(b"server", b"client", &pa, &pb, &ka, &w.to_bytes());
        assert_eq!(
            hex(&Sha256::digest(tt.as_slice())[..KE_LENGTH]),
            "0e0672dc86f8e45565d338b0540abe69"
        );
    }

    #[test]
    fn rfc9382_vector_with_both_identities_absent_drives_the_session() {
        let provider = Spake2PakeProvider::new();
        let w = scalar("7bf46c454b4c1b25799527d896508afd5fc62ef4ec59db1efb49113063d70cca");
        let x = scalar("8cef65df64bb2d0f83540c53632de911b5b24b3eab6cc74a97609fd659e95473");
        let y = scalar("d7a66f64074a84652d8d623a92e20c9675c61cb5b4f6a0063e4648a2fdc02d53");
        let initiator = provider.session(PakeRole::Initiator, w, x);
        let acceptor = provider.session(PakeRole::Acceptor, w, y);
        let initiator_ke = initiator
            .derive_shared_secret(&acceptor.local_share())
            .unwrap();
        let acceptor_ke = acceptor
            .derive_shared_secret(&initiator.local_share())
            .unwrap();
        assert_eq!(
            hex(initiator_ke.as_slice()),
            "fc6374762ba5cf11f4b2caa08b2cd1b9"
        );
        assert_eq!(initiator_ke, acceptor_ke);
    }

    /// Vectors from the Kotlin production provider over OpenSSL (`generatePake` in
    /// `tools/fixture-gen`): PIN to `w`, both shares, and Ke, with fixed ephemeral scalars.
    #[test]
    fn kotlin_provider_golden_vectors() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/kotlin_pake_golden.json"))
                .unwrap();
        let cases = fixture["spake2"].as_array().unwrap();
        assert!(!cases.is_empty());
        let provider = Spake2PakeProvider::new();
        for case in cases {
            let field = |name: &str| case[name].as_str().unwrap();
            let pin_context = unhex(field("pinContext"));
            let initiator_w = derive_w(field("initiatorPin").as_bytes(), &pin_context).unwrap();
            let acceptor_w = derive_w(field("acceptorPin").as_bytes(), &pin_context).unwrap();
            assert_eq!(hex(&initiator_w.to_bytes()), field("initiatorW"));
            assert_eq!(hex(&acceptor_w.to_bytes()), field("acceptorW"));

            let initiator = provider.session(PakeRole::Initiator, initiator_w, scalar(field("x")));
            let acceptor = provider.session(PakeRole::Acceptor, acceptor_w, scalar(field("y")));
            assert_eq!(hex(&initiator.local_share()), field("pA"));
            assert_eq!(hex(&acceptor.local_share()), field("pB"));

            let initiator_ke = initiator
                .derive_shared_secret(&acceptor.local_share())
                .unwrap();
            let acceptor_ke = acceptor
                .derive_shared_secret(&initiator.local_share())
                .unwrap();
            assert_eq!(hex(initiator_ke.as_slice()), field("initiatorKe"));
            assert_eq!(hex(acceptor_ke.as_slice()), field("acceptorKe"));
        }
    }

    #[test]
    fn reduce_wide_matches_big_integer_reduction() {
        // 2^256 mod n = 2^256 - n.
        let mut one_then_zeros = [0u8; W_WIDE_LENGTH];
        one_then_zeros[W_WIDE_LENGTH - 33] = 1;
        assert_eq!(
            hex(&reduce_wide(&one_then_zeros).to_bytes()),
            "00000000ffffffff00000000000000004319055258e8617b0c46353d039cdaaf"
        );
        // n itself reduces to zero.
        let mut n = [0u8; W_WIDE_LENGTH];
        n[16..].copy_from_slice(&unhex(
            "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
        ));
        assert!(bool::from(reduce_wide(&n).is_zero()));
    }

    // Provider behaviour (Kotlin `Spake2PakeProviderTest`).

    const SESSION_ID: [u8; SESSION_ID_SIZE] = [0x0A; SESSION_ID_SIZE];

    fn context(token_generation: i64) -> PakeContext {
        let pin_context = encode_pin_context(
            &SESSION_ID,
            token_generation,
            "acceptor-app",
            "initiator-app",
            &[0x66; 8],
            &[0x77; 8],
            &[0x44; 8],
            &[0x55; 8],
        );
        PakeContext::new(
            &SESSION_ID,
            "initiator-app".into(),
            "acceptor-app".into(),
            pin_context,
        )
        .unwrap()
    }

    fn agree(
        initiator: (PakeRole, &str, &PakeContext),
        acceptor: (PakeRole, &str, &PakeContext),
    ) -> bool {
        let provider = Spake2PakeProvider::new();
        let one = provider
            .create_session(initiator.0, initiator.1, initiator.2)
            .unwrap();
        let two = provider
            .create_session(acceptor.0, acceptor.1, acceptor.2)
            .unwrap();
        let ke_one = one.derive_shared_secret(&two.local_share()).unwrap();
        let ke_two = two.derive_shared_secret(&one.local_share()).unwrap();
        ke_one == ke_two
    }

    #[test]
    fn same_pin_and_context_agree_on_ke() {
        let ctx = context(1);
        let provider = Spake2PakeProvider::new();
        let share = provider
            .create_session(PakeRole::Initiator, "620632", &ctx)
            .unwrap()
            .local_share();
        assert_eq!(share[0], 0x04);
        assert!(agree(
            (PakeRole::Initiator, "620632", &ctx),
            (PakeRole::Acceptor, "620632", &ctx)
        ));
    }

    #[test]
    fn wrong_pin_disagrees() {
        let ctx = context(1);
        assert!(!agree(
            (PakeRole::Initiator, "620632", &ctx),
            (PakeRole::Acceptor, "000000", &ctx)
        ));
    }

    #[test]
    fn different_context_disagrees_even_with_same_pin() {
        assert!(!agree(
            (PakeRole::Initiator, "620632", &context(1)),
            (PakeRole::Acceptor, "620632", &context(2))
        ));
    }

    #[test]
    fn same_role_on_both_sides_does_not_converge() {
        let ctx = context(1);
        assert!(!agree(
            (PakeRole::Initiator, "620632", &ctx),
            (PakeRole::Initiator, "620632", &ctx)
        ));
    }

    #[test]
    fn fresh_sessions_use_fresh_randomness() {
        let ctx = context(1);
        let provider = Spake2PakeProvider::new();
        let a = provider
            .create_session(PakeRole::Initiator, "620632", &ctx)
            .unwrap();
        let b = provider
            .create_session(PakeRole::Initiator, "620632", &ctx)
            .unwrap();
        assert_ne!(a.local_share(), b.local_share());
    }

    #[test]
    fn malformed_peer_shares_are_rejected() {
        let ctx = context(1);
        let provider = Spake2PakeProvider::new();
        let initiator = provider
            .create_session(PakeRole::Initiator, "620632", &ctx)
            .unwrap();
        let acceptor = provider
            .create_session(PakeRole::Acceptor, "620632", &ctx)
            .unwrap();
        let uncompressed = acceptor.local_share();
        let compressed = [&[0x02][..], &uncompressed[1..33]].concat();
        let mut hybrid = uncompressed;
        hybrid[0] = 0x06;
        let mut off_curve = uncompressed;
        off_curve[64] ^= 1;

        for share in [
            &[0x04; 65][..],
            &compressed,
            &hybrid,
            &off_curve,
            &[0x00],
            &[],
        ] {
            assert!(initiator.derive_shared_secret(share).is_err());
        }
    }

    #[test]
    fn peer_share_stripping_to_identity_is_rejected() {
        let provider = Spake2PakeProvider::new();
        let w = scalar(W1);
        let initiator = provider.session(PakeRole::Initiator, w, scalar(X1));
        // pB = w*N with no ephemeral part: pB - w*N is the identity.
        let share = encode_uncompressed(&(provider.n * w));
        assert_eq!(
            initiator.derive_shared_secret(&share),
            Err(PakeError("SPAKE2 peer share strips to the identity"))
        );
    }

    #[test]
    fn pake_context_validates_inputs() {
        assert!(PakeContext::new(&[0; 15], "a".into(), "b".into(), vec![1]).is_err());
        assert!(PakeContext::new(&[0; 16], "a".into(), "b".into(), vec![]).is_err());
        assert!(PakeContext::new(&[0; 16], "a".into(), "b".into(), vec![1]).is_ok());
    }

    /// The real provider's Ke drives the full v3 confirmation through the key schedule.
    #[test]
    fn real_provider_drives_full_mutual_confirmation() {
        let ctx = context(1);
        let provider = Spake2PakeProvider::new();
        assert_eq!(provider.ciphersuite(), CIPHERSUITE_SPAKE2_P256);
        let initiator = provider
            .create_session(PakeRole::Initiator, "620632", &ctx)
            .unwrap();
        let acceptor = provider
            .create_session(PakeRole::Acceptor, "620632", &ctx)
            .unwrap();
        let (initiator_share, acceptor_share) = (initiator.local_share(), acceptor.local_share());
        let initiator_ke = initiator.derive_shared_secret(&acceptor_share).unwrap();
        let acceptor_ke = acceptor.derive_shared_secret(&initiator_share).unwrap();

        let th = transcript_hash(&PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
            session_id: SESSION_ID.to_vec(),
            token_generation: 1,
            initiator_app_instance_id: "initiator-app".into(),
            acceptor_app_instance_id: "acceptor-app".into(),
            initiator_nonce: vec![0x22; NONCE_SIZE],
            acceptor_nonce: vec![0x33; NONCE_SIZE],
            initiator_sign_public_key: vec![0x44; 8],
            initiator_crypt_public_key: vec![0x55; 8],
            acceptor_sign_public_key: vec![0x66; 8],
            acceptor_crypt_public_key: vec![0x77; 8],
            initiator_pake_share: initiator_share.to_vec(),
            acceptor_pake_share: acceptor_share.to_vec(),
            intent_hash: vec![0xAA; 32],
            offer_hash: vec![0xBB; 32],
            negotiated_capabilities: vec![],
        });
        let ik = derive_session_keys(&th, initiator_ke.as_slice());
        let ak = derive_session_keys(&th, acceptor_ke.as_slice());

        type MacFn = fn(&PairingSessionKeys, &[u8]) -> [u8; 32];
        let pairs: [MacFn; 4] = [
            initiator_confirmation,
            acceptor_confirmation,
            commit_mac,
            receipt_mac,
        ];
        for mac in pairs {
            assert!(constant_time_equals(&mac(&ik, &th), &mac(&ak, &th)));
        }
    }
}
