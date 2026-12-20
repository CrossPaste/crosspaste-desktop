//! Long-lived self-signed X.509 v3 device TLS identity (ECDSA P-256) and strict DER
//! SubjectPublicKeyInfo (SPKI) SHA-256 fingerprint utilities for Protocol v4 mTLS pinning.
//!
//! Certificates are self-signed end-entity leaves without ephemeral LAN IP SANs; peer trust
//! is established purely by SPKI SHA-256 pinning rather than public CA chains or hostname
//! matching.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use p256::SecretKey;
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::key_pair::{EcKeyPair, encode_public_key};
use crate::signature::{sign_data, verify_data};
use crate::{Error, random_bytes};

/// Length in bytes of a SHA-256 SubjectPublicKeyInfo fingerprint.
pub const SPKI_SHA256_LEN: usize = 32;

/// 32-byte SHA-256 digest of a certificate's DER-encoded `SubjectPublicKeyInfo`.
pub type SpkiSha256 = [u8; SPKI_SHA256_LEN];

const IDENTITY_CONTAINER_VERSION: u32 = 1;
const SERIAL_NUMBER_LEN: usize = 16;
const COMMON_NAME: &str = "CrossPaste Device";
/// 2024-01-01T00:00:00Z in RFC 5280 UTCTime (`YYMMDDHHMMSSZ`, required for years <= 2049).
const NOT_BEFORE_UTC: &[u8] = b"240101000000Z";
/// 2099-12-31T23:59:59Z in RFC 5280 GeneralizedTime (`YYYYMMDDHHMMSSZ`, required for years >= 2050).
const NOT_AFTER_GENERALIZED: &[u8] = b"20991231235959Z";

// ASN.1 DER tags
const TAG_BOOLEAN: u8 = 0x01;
const TAG_INTEGER: u8 = 0x02;
const TAG_BIT_STRING: u8 = 0x03;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_OID: u8 = 0x06;
const TAG_UTF8_STRING: u8 = 0x0C;
const TAG_UTC_TIME: u8 = 0x17;
const TAG_GENERALIZED_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_EXPLICIT_0: u8 = 0xA0;
const TAG_EXPLICIT_3: u8 = 0xA3;

// ASN.1 DER OID value encodings (without tag/length)
/// `1.2.840.10045.4.3.2` (ecdsa-with-SHA256, RFC 5758 §3.2: no parameters).
const OID_ECDSA_WITH_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
/// `2.5.4.3` (id-at-commonName).
const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// `2.5.29.15` (id-ce-keyUsage).
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
/// `2.5.29.19` (id-ce-basicConstraints).
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
/// `2.5.29.37` (id-ce-extKeyUsage).
const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
/// `1.3.6.1.5.5.7.3.1` (id-kp-serverAuth).
const OID_SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
/// `1.3.6.1.5.5.7.3.2` (id-kp-clientAuth).
const OID_CLIENT_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];

/// Local device TLS identity: self-signed X.509 v3 certificate, PKCS#8 private key, and cached
/// SPKI SHA-256 fingerprint.
#[derive(Clone)]
pub struct TlsIdentity {
    certificate_der: Vec<u8>,
    private_key_pkcs8_der: Zeroizing<Vec<u8>>,
    spki_sha256: SpkiSha256,
}

impl std::fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsIdentity")
            .field("certificate_der_len", &self.certificate_der.len())
            .field("spki_sha256", &self.spki_sha256_hex())
            .finish_non_exhaustive()
    }
}

impl TlsIdentity {
    /// Generates a new ECDSA P-256 key pair and signs a long-lived X.509 v3 end-entity
    /// certificate for both TLS server and mTLS client authentication.
    pub fn generate() -> Self {
        Self::from_secret_key(&EcKeyPair::generate().secret)
    }

    /// Builds a self-signed X.509 v3 device identity backed by `secret`, deriving the
    /// certificate's public key directly from `secret` so key and certificate always match.
    pub fn from_secret_key(secret: &SecretKey) -> Self {
        let mut serial = random_bytes(SERIAL_NUMBER_LEN);
        // RFC 5280 §4.1.2.2: positive minimal DER INTEGER (MSB clear, leading byte non-zero).
        serial[0] = (serial[0] & 0x7F) | 0x01;
        Self::from_secret_key_with_serial(secret, &serial)
    }

    fn from_secret_key_with_serial(secret: &SecretKey, serial: &[u8]) -> Self {
        let public = secret.public_key();
        let spki_der = encode_public_key(&public);
        let tbs_der = build_tbs_certificate(serial, &spki_der);
        let sig_der = sign_data(secret, &tbs_der);

        let mut cert_body = Vec::with_capacity(tbs_der.len() + sig_der.len() + 32);
        cert_body.extend_from_slice(&tbs_der);
        write_ecdsa_sha256_alg_id(&mut cert_body);
        write_bit_string(&mut cert_body, 0, &sig_der);

        let mut certificate_der = Vec::with_capacity(cert_body.len() + 4);
        write_tlv(&mut certificate_der, TAG_SEQUENCE, &cert_body);

        // Encode PKCS#8 with the embedded SEC1 public key so both `aws-lc-rs` and `ring`
        // crypto providers accept the private key without conversion.
        let pkcs8_doc = secret
            .to_pkcs8_der()
            .expect("P-256 secret key encodes as PKCS#8 DER");
        let private_key_pkcs8_der = Zeroizing::new(pkcs8_doc.as_bytes().to_vec());
        let spki_sha256 = sha256_bytes(&spki_der);

        Self {
            certificate_der,
            private_key_pkcs8_der,
            spki_sha256,
        }
    }

    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate_der
    }

    pub fn private_key_pkcs8_der(&self) -> &[u8] {
        &self.private_key_pkcs8_der
    }

    pub fn spki_sha256(&self) -> &SpkiSha256 {
        &self.spki_sha256
    }

    pub fn spki_sha256_hex(&self) -> String {
        format_spki_sha256_hex(&self.spki_sha256)
    }

    pub fn spki_sha256_base64(&self) -> String {
        format_spki_sha256_base64(&self.spki_sha256)
    }

    /// Serializes the identity as `u32_be(version) || seg(cert_der) || seg(pkcs8_key_der)`.
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(
            4 + 4 + self.certificate_der.len() + 4 + self.private_key_pkcs8_der.len(),
        ));
        out.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut out, &self.certificate_der);
        write_segment(&mut out, &self.private_key_pkcs8_der);
        out
    }

    /// Deserializes and validates a stored [`TlsIdentity`], verifying the PKCS#8 private key,
    /// X.509 DER certificate structure, key-to-certificate SPKI match, and self-signature.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (version_bytes, rest) = bytes
            .split_first_chunk::<4>()
            .ok_or(Error::Truncated("TLS identity version"))?;
        let version = u32::from_be_bytes(*version_bytes);
        if version != IDENTITY_CONTAINER_VERSION {
            return Err(Error::InvalidCertificate(
                "unsupported TLS identity version",
            ));
        }
        let (cert_der, rest) = read_segment(rest, "TLS certificate")?;
        let (key_der, trailing) = read_segment(rest, "TLS private key")?;
        if !trailing.is_empty() {
            return Err(Error::InvalidCertificate("trailing bytes in TLS identity"));
        }

        let secret = SecretKey::from_pkcs8_der(key_der)
            .map_err(|_| Error::InvalidKey("TLS PKCS#8 private key"))?;
        let parsed = parse_certificate_parts(cert_der)?;
        let mut expected_sig_alg = Vec::with_capacity(OID_ECDSA_WITH_SHA256.len() + 4);
        write_ecdsa_sha256_alg_id(&mut expected_sig_alg);
        if parsed.signature_algorithm_der != expected_sig_alg.as_slice() {
            return Err(Error::InvalidCertificate(
                "unsupported TLS certificate signature algorithm",
            ));
        }
        let expected_spki = encode_public_key(&secret.public_key());
        if parsed.spki_der != expected_spki.as_slice() {
            return Err(Error::InvalidCertificate(
                "TLS private key does not match certificate public key",
            ));
        }
        if !verify_data(&secret.public_key(), parsed.signature_der, parsed.tbs_der) {
            return Err(Error::InvalidCertificate(
                "TLS certificate self-signature verification failed",
            ));
        }

        // Normalize to standard PKCS#8 DER (with embedded public key) in case an older or
        // external encoder omitted the optional SEC1 public key field.
        let normalized_pkcs8 = secret
            .to_pkcs8_der()
            .expect("P-256 secret key encodes as PKCS#8 DER");

        Ok(Self {
            certificate_der: cert_der.to_vec(),
            private_key_pkcs8_der: Zeroizing::new(normalized_pkcs8.as_bytes().to_vec()),
            spki_sha256: sha256_bytes(parsed.spki_der),
        })
    }
}

/// Strictly parses a DER-encoded X.509 certificate (v1, v2, or v3; any key algorithm) and
/// returns the exact raw DER slice of its `SubjectPublicKeyInfo` field.
pub fn extract_spki_der(cert_der: &[u8]) -> Result<&[u8], Error> {
    Ok(parse_certificate_parts(cert_der)?.spki_der)
}

/// Computes the 32-byte SHA-256 fingerprint of a DER-encoded X.509 certificate's
/// `SubjectPublicKeyInfo`.
pub fn extract_spki_sha256(cert_der: &[u8]) -> Result<SpkiSha256, Error> {
    let spki_der = extract_spki_der(cert_der)?;
    Ok(sha256_bytes(spki_der))
}

/// Constant-time comparison of two 32-byte SPKI SHA-256 fingerprints.
pub fn spki_sha256_equals(first: &[u8], second: &[u8]) -> bool {
    first.len() == SPKI_SHA256_LEN
        && second.len() == SPKI_SHA256_LEN
        && bool::from(first.ct_eq(second))
}

/// Formats a 32-byte SPKI SHA-256 fingerprint as 64 lowercase hexadecimal characters.
pub fn format_spki_sha256_hex(fp: &SpkiSha256) -> String {
    let mut out = String::with_capacity(SPKI_SHA256_LEN * 2);
    for byte in fp {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Parses 64 hexadecimal characters (case-insensitive) into a 32-byte SPKI SHA-256 fingerprint.
pub fn parse_spki_sha256_hex(input: &str) -> Result<SpkiSha256, Error> {
    if input.len() != SPKI_SHA256_LEN * 2 || !input.is_ascii() {
        return Err(Error::InvalidFingerprint("SPKI SHA-256 hex length"));
    }
    let mut out = [0u8; SPKI_SHA256_LEN];
    let (chunks, _) = input.as_bytes().as_chunks::<2>();
    for (slot, chunk) in out.iter_mut().zip(chunks) {
        let hi = decode_hex_nibble(chunk[0])?;
        let lo = decode_hex_nibble(chunk[1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encodes a 32-byte SPKI SHA-256 fingerprint as standard Base64 (44 characters).
pub fn format_spki_sha256_base64(fp: &SpkiSha256) -> String {
    STANDARD.encode(fp)
}

/// Decodes a standard Base64-encoded 32-byte SPKI SHA-256 fingerprint.
pub fn parse_spki_sha256_base64(input: &str) -> Result<SpkiSha256, Error> {
    let decoded = STANDARD
        .decode(input)
        .map_err(|_| Error::InvalidFingerprint("SPKI SHA-256 base64"))?;
    decoded
        .try_into()
        .map_err(|_| Error::InvalidFingerprint("SPKI SHA-256 length"))
}

fn decode_hex_nibble(byte: u8) -> Result<u8, Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::InvalidFingerprint("SPKI SHA-256 hex character")),
    }
}

fn sha256_bytes(data: &[u8]) -> SpkiSha256 {
    Sha256::digest(data).into()
}

// ---------------------------------------------------------------------------
// Minimal RFC 5280 X.509 v3 DER encoder
// ---------------------------------------------------------------------------

fn build_tbs_certificate(serial: &[u8], spki_der: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(spki_der.len() + 192);

    // version [0] EXPLICIT INTEGER (2 = v3)
    let mut version_int = Vec::with_capacity(3);
    write_tlv(&mut version_int, TAG_INTEGER, &[0x02]);
    write_tlv(&mut body, TAG_EXPLICIT_0, &version_int);

    // serialNumber INTEGER (caller ensures MSB clear & minimal positive encoding)
    write_tlv(&mut body, TAG_INTEGER, serial);

    // signature AlgorithmIdentifier (ecdsa-with-SHA256, no NULL params per RFC 5758)
    write_ecdsa_sha256_alg_id(&mut body);

    // issuer Name
    let name = build_common_name(COMMON_NAME);
    body.extend_from_slice(&name);

    // validity Validity { notBefore UTCTime, notAfter GeneralizedTime }
    let mut validity = Vec::with_capacity(36);
    write_tlv(&mut validity, TAG_UTC_TIME, NOT_BEFORE_UTC);
    write_tlv(&mut validity, TAG_GENERALIZED_TIME, NOT_AFTER_GENERALIZED);
    write_tlv(&mut body, TAG_SEQUENCE, &validity);

    // subject Name (self-signed: identical to issuer)
    body.extend_from_slice(&name);

    // subjectPublicKeyInfo SubjectPublicKeyInfo (already complete DER SEQUENCE)
    body.extend_from_slice(spki_der);

    // extensions [3] EXPLICIT Extensions
    let extensions = build_extensions();
    write_tlv(&mut body, TAG_EXPLICIT_3, &extensions);

    let mut tbs = Vec::with_capacity(body.len() + 4);
    write_tlv(&mut tbs, TAG_SEQUENCE, &body);
    tbs
}

fn write_ecdsa_sha256_alg_id(out: &mut Vec<u8>) {
    let mut inner = Vec::with_capacity(OID_ECDSA_WITH_SHA256.len() + 2);
    write_tlv(&mut inner, TAG_OID, OID_ECDSA_WITH_SHA256);
    write_tlv(out, TAG_SEQUENCE, &inner);
}

fn build_common_name(cn: &str) -> Vec<u8> {
    let mut atv_inner = Vec::with_capacity(cn.len() + 10);
    write_tlv(&mut atv_inner, TAG_OID, OID_COMMON_NAME);
    write_tlv(&mut atv_inner, TAG_UTF8_STRING, cn.as_bytes());

    let mut atv = Vec::with_capacity(atv_inner.len() + 2);
    write_tlv(&mut atv, TAG_SEQUENCE, &atv_inner);

    let mut rdn = Vec::with_capacity(atv.len() + 2);
    write_tlv(&mut rdn, TAG_SET, &atv);

    let mut name = Vec::with_capacity(rdn.len() + 2);
    write_tlv(&mut name, TAG_SEQUENCE, &rdn);
    name
}

fn build_extensions() -> Vec<u8> {
    let mut list = Vec::with_capacity(80);

    // 1. BasicConstraints (critical = TRUE, cA = FALSE -> empty SEQUENCE {})
    let mut bc_value = Vec::with_capacity(2);
    write_tlv(&mut bc_value, TAG_SEQUENCE, &[]);
    write_extension(&mut list, OID_BASIC_CONSTRAINTS, true, &bc_value);

    // 2. KeyUsage (critical = TRUE, digitalSignature = bit 0 -> 0x80 with 7 unused bits)
    let mut ku_value = Vec::with_capacity(4);
    write_bit_string(&mut ku_value, 7, &[0x80]);
    write_extension(&mut list, OID_KEY_USAGE, true, &ku_value);

    // 3. ExtendedKeyUsage (non-critical, serverAuth + clientAuth)
    let mut eku_inner = Vec::with_capacity(24);
    write_tlv(&mut eku_inner, TAG_OID, OID_SERVER_AUTH);
    write_tlv(&mut eku_inner, TAG_OID, OID_CLIENT_AUTH);
    let mut eku_value = Vec::with_capacity(eku_inner.len() + 2);
    write_tlv(&mut eku_value, TAG_SEQUENCE, &eku_inner);
    write_extension(&mut list, OID_EXT_KEY_USAGE, false, &eku_value);

    let mut seq = Vec::with_capacity(list.len() + 4);
    write_tlv(&mut seq, TAG_SEQUENCE, &list);
    seq
}

fn write_extension(out: &mut Vec<u8>, oid: &[u8], critical: bool, extn_value: &[u8]) {
    let mut inner = Vec::with_capacity(oid.len() + extn_value.len() + 10);
    write_tlv(&mut inner, TAG_OID, oid);
    if critical {
        write_tlv(&mut inner, TAG_BOOLEAN, &[0xFF]);
    }
    write_tlv(&mut inner, TAG_OCTET_STRING, extn_value);
    write_tlv(out, TAG_SEQUENCE, &inner);
}

fn write_bit_string(out: &mut Vec<u8>, unused_bits: u8, bytes: &[u8]) {
    let mut inner = Vec::with_capacity(bytes.len() + 1);
    inner.push(unused_bits);
    inner.extend_from_slice(bytes);
    write_tlv(out, TAG_BIT_STRING, &inner);
}

fn write_tlv(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    write_der_length(out, value.len());
    out.extend_from_slice(value);
}

fn write_der_length(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(0x82);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        let bytes = (len as u32).to_be_bytes();
        let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(3);
        let octets = &bytes[first_nonzero..];
        out.push(0x80 | octets.len() as u8);
        out.extend_from_slice(octets);
    }
}

// ---------------------------------------------------------------------------
// Strict RFC 5280 DER parser for SPKI and self-signature verification
// ---------------------------------------------------------------------------

struct ParsedCertificate<'a> {
    tbs_der: &'a [u8],
    signature_algorithm_der: &'a [u8],
    spki_der: &'a [u8],
    signature_der: &'a [u8],
}

fn parse_certificate_parts(cert_der: &[u8]) -> Result<ParsedCertificate<'_>, Error> {
    let (cert_tlv, trailing) = read_tlv(cert_der, TAG_SEQUENCE, "certificate")?;
    if !trailing.is_empty() {
        return Err(Error::InvalidCertificate(
            "trailing bytes after certificate",
        ));
    }

    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    let (tbs_tlv, rest) = read_tlv(cert_tlv.value, TAG_SEQUENCE, "tbsCertificate")?;
    let (sig_alg_tlv, rest) = read_tlv(rest, TAG_SEQUENCE, "signatureAlgorithm")?;
    let (sig_val_tlv, rest) = read_tlv(rest, TAG_BIT_STRING, "signatureValue")?;
    if !rest.is_empty() {
        return Err(Error::InvalidCertificate(
            "trailing bytes inside Certificate",
        ));
    }
    let (&unused_bits, signature_der) = sig_val_tlv
        .value
        .split_first()
        .ok_or(Error::InvalidCertificate("empty signatureValue"))?;
    if unused_bits != 0 {
        return Err(Error::InvalidCertificate(
            "non-zero unused bits in signatureValue",
        ));
    }

    // TBSCertificate ::= SEQUENCE {
    //   version [0] EXPLICIT Version OPTIONAL,
    //   serialNumber INTEGER,
    //   signature AlgorithmIdentifier (SEQUENCE),
    //   issuer Name (SEQUENCE),
    //   validity Validity (SEQUENCE),
    //   subject Name (SEQUENCE),
    //   subjectPublicKeyInfo SubjectPublicKeyInfo (SEQUENCE),
    //   ...
    // }
    let mut cursor = tbs_tlv.value;
    if cursor.first() == Some(&TAG_EXPLICIT_0) {
        let (version_ctx, next) = read_tlv(cursor, TAG_EXPLICIT_0, "version")?;
        let (_ver_int, ver_trailing) = read_tlv(version_ctx.value, TAG_INTEGER, "version integer")?;
        if !ver_trailing.is_empty() {
            return Err(Error::InvalidCertificate("trailing bytes in version"));
        }
        cursor = next;
    }
    let (_serial, cursor) = read_tlv(cursor, TAG_INTEGER, "serialNumber")?;
    let (tbs_sig_tlv, cursor) = read_tlv(cursor, TAG_SEQUENCE, "tbs signature")?;
    // RFC 5280 §4.1.1.2: Certificate.signatureAlgorithm must match TBSCertificate.signature.
    if sig_alg_tlv.full != tbs_sig_tlv.full {
        return Err(Error::InvalidCertificate(
            "signatureAlgorithm does not match TBSCertificate.signature",
        ));
    }
    let (_issuer, cursor) = read_tlv(cursor, TAG_SEQUENCE, "issuer")?;
    let (_validity, cursor) = read_tlv(cursor, TAG_SEQUENCE, "validity")?;
    let (_subject, cursor) = read_tlv(cursor, TAG_SEQUENCE, "subject")?;
    let (spki_tlv, _optional_tail) = read_tlv(cursor, TAG_SEQUENCE, "subjectPublicKeyInfo")?;

    // Validate SPKI inner structure: SEQUENCE { AlgorithmIdentifier (SEQUENCE), BIT STRING }
    let (_alg_id, spki_rest) = read_tlv(spki_tlv.value, TAG_SEQUENCE, "spki algorithm")?;
    let (pub_key_bits, spki_trailing) =
        read_tlv(spki_rest, TAG_BIT_STRING, "spki subjectPublicKey")?;
    if !spki_trailing.is_empty() {
        return Err(Error::InvalidCertificate(
            "trailing bytes in SubjectPublicKeyInfo",
        ));
    }
    let Some(&spki_unused_bits) = pub_key_bits.value.first() else {
        return Err(Error::InvalidCertificate("empty spki BIT STRING"));
    };
    if spki_unused_bits > 7 || pub_key_bits.value.len() < 2 {
        return Err(Error::InvalidCertificate("invalid spki BIT STRING"));
    }

    Ok(ParsedCertificate {
        tbs_der: tbs_tlv.full,
        signature_algorithm_der: sig_alg_tlv.full,
        spki_der: spki_tlv.full,
        signature_der,
    })
}

struct DerTlv<'a> {
    /// Complete TLV slice (`tag || length || value`).
    full: &'a [u8],
    /// Value bytes only.
    value: &'a [u8],
}

fn read_tlv<'a>(
    input: &'a [u8],
    expected_tag: u8,
    label: &'static str,
) -> Result<(DerTlv<'a>, &'a [u8]), Error> {
    let (&tag, rest) = input
        .split_first()
        .ok_or(Error::InvalidCertificate(label))?;
    if tag != expected_tag {
        return Err(Error::InvalidCertificate(label));
    }
    let (len, header_len) = read_der_length(rest, label)?;
    let total_header = 1 + header_len;
    let total_len = total_header
        .checked_add(len)
        .ok_or(Error::InvalidCertificate(label))?;
    if input.len() < total_len {
        return Err(Error::InvalidCertificate(label));
    }
    let full = &input[..total_len];
    let value = &input[total_header..total_len];
    let remaining = &input[total_len..];
    Ok((DerTlv { full, value }, remaining))
}

/// Decodes a strict DER length, returning `(value_len, length_field_byte_count)`.
fn read_der_length(input: &[u8], label: &'static str) -> Result<(usize, usize), Error> {
    let (&first, rest) = input
        .split_first()
        .ok_or(Error::InvalidCertificate(label))?;
    if first < 0x80 {
        return Ok((usize::from(first), 1));
    }
    // Reject indefinite length (0x80) and > 4-byte lengths.
    let num_octets = usize::from(first & 0x7F);
    if num_octets == 0 || num_octets > 4 || rest.len() < num_octets {
        return Err(Error::InvalidCertificate(label));
    }
    let octets = &rest[..num_octets];
    // Strict DER forbids leading zero octets in long-form length.
    if octets[0] == 0 {
        return Err(Error::InvalidCertificate(label));
    }
    let mut len: usize = 0;
    for &b in octets {
        len = (len << 8) | usize::from(b);
    }
    // Strict DER requires short form for lengths < 128.
    if len < 0x80 {
        return Err(Error::InvalidCertificate(label));
    }
    Ok((len, 1 + num_octets))
}

fn write_segment(out: &mut Vec<u8>, segment: &[u8]) {
    let len = u32::try_from(segment.len()).expect("segment fits in u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(segment);
}

fn read_segment<'a>(bytes: &'a [u8], label: &'static str) -> Result<(&'a [u8], &'a [u8]), Error> {
    let (len_bytes, rest) = bytes
        .split_first_chunk::<4>()
        .ok_or(Error::Truncated(label))?;
    let len = u32::from_be_bytes(*len_bytes) as usize;
    if rest.len() < len {
        return Err(Error::Truncated(label));
    }
    Ok(rest.split_at(len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_identity_has_valid_cert_spki_and_round_trips() {
        let identity = TlsIdentity::generate();
        assert!(!identity.certificate_der().is_empty());
        assert!(!identity.private_key_pkcs8_der().is_empty());

        // Extracted SPKI from the DER cert matches the private key's public key SPKI byte-for-byte.
        let secret = SecretKey::from_pkcs8_der(identity.private_key_pkcs8_der()).unwrap();
        let expected_spki = encode_public_key(&secret.public_key());
        assert_eq!(expected_spki.len(), 91);
        assert_eq!(
            extract_spki_der(identity.certificate_der()).unwrap(),
            expected_spki.as_slice()
        );
        assert_eq!(
            extract_spki_sha256(identity.certificate_der()).unwrap(),
            *identity.spki_sha256()
        );

        // Serialization round-trip preserves cert, key, and fingerprint.
        let encoded = identity.to_bytes();
        let decoded = TlsIdentity::from_bytes(&encoded).unwrap();
        assert_eq!(decoded.certificate_der(), identity.certificate_der());
        assert_eq!(
            decoded.private_key_pkcs8_der(),
            identity.private_key_pkcs8_der()
        );
        assert_eq!(decoded.spki_sha256(), identity.spki_sha256());
    }

    #[test]
    fn two_identities_have_distinct_fingerprints() {
        let a = TlsIdentity::generate();
        let b = TlsIdentity::generate();
        assert_ne!(a.spki_sha256(), b.spki_sha256());
        assert!(spki_sha256_equals(a.spki_sha256(), a.spki_sha256()));
        assert!(!spki_sha256_equals(a.spki_sha256(), b.spki_sha256()));
        assert!(!spki_sha256_equals(&a.spki_sha256()[..31], a.spki_sha256()));
    }

    #[test]
    fn hex_and_base64_fingerprint_round_trip_and_validation() {
        let id = TlsIdentity::generate();
        let hex = id.spki_sha256_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_spki_sha256_hex(&hex).unwrap(), *id.spki_sha256());
        assert_eq!(
            parse_spki_sha256_hex(&hex.to_ascii_uppercase()).unwrap(),
            *id.spki_sha256()
        );

        let b64 = id.spki_sha256_base64();
        assert_eq!(b64.len(), 44);
        assert_eq!(parse_spki_sha256_base64(&b64).unwrap(), *id.spki_sha256());

        assert!(parse_spki_sha256_hex("deadbeef").is_err());
        assert!(parse_spki_sha256_hex(&"z".repeat(64)).is_err());
        assert!(parse_spki_sha256_base64("not-valid-base64!").is_err());
        assert!(parse_spki_sha256_base64(&STANDARD.encode([1u8; 31])).is_err());
    }

    #[test]
    fn from_bytes_rejects_mismatched_key_tampered_cert_and_bad_version() {
        let a = TlsIdentity::generate();
        let b = TlsIdentity::generate();

        // Wrong container version
        let mut wrong_ver = a.to_bytes().to_vec();
        wrong_ver[3] = 2;
        assert!(matches!(
            TlsIdentity::from_bytes(&wrong_ver),
            Err(Error::InvalidCertificate(_))
        ));

        // Trailing bytes after container
        let mut with_trailing = a.to_bytes().to_vec();
        with_trailing.push(0x00);
        assert!(matches!(
            TlsIdentity::from_bytes(&with_trailing),
            Err(Error::InvalidCertificate(_))
        ));

        // Mismatched cert (a) and private key (b)
        let mut mismatched = Vec::new();
        mismatched.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut mismatched, a.certificate_der());
        write_segment(&mut mismatched, b.private_key_pkcs8_der());
        assert!(matches!(
            TlsIdentity::from_bytes(&mismatched),
            Err(Error::InvalidCertificate(_))
        ));

        // Tampered certificate signature byte
        let mut tampered_cert = a.certificate_der().to_vec();
        let last = tampered_cert.len() - 1;
        tampered_cert[last] ^= 0x01;
        let mut tampered_container = Vec::new();
        tampered_container.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut tampered_container, &tampered_cert);
        write_segment(&mut tampered_container, a.private_key_pkcs8_der());
        assert!(matches!(
            TlsIdentity::from_bytes(&tampered_container),
            Err(Error::InvalidCertificate(_))
        ));
    }

    #[test]
    fn extract_spki_handles_v1_cert_without_version_tag_and_rejects_malformed_der() {
        // Construct a minimal X.509 v1 certificate (no [0] EXPLICIT version field).
        let key_pair = EcKeyPair::generate();
        let spki_der = encode_public_key(&key_pair.public);

        let mut tbs_body = Vec::new();
        write_tlv(&mut tbs_body, TAG_INTEGER, &[0x01]); // serialNumber
        write_ecdsa_sha256_alg_id(&mut tbs_body); // signature
        let name = build_common_name("v1-peer");
        tbs_body.extend_from_slice(&name); // issuer
        let mut validity = Vec::new();
        write_tlv(&mut validity, TAG_UTC_TIME, NOT_BEFORE_UTC);
        write_tlv(&mut validity, TAG_GENERALIZED_TIME, NOT_AFTER_GENERALIZED);
        write_tlv(&mut tbs_body, TAG_SEQUENCE, &validity);
        tbs_body.extend_from_slice(&name); // subject
        tbs_body.extend_from_slice(&spki_der); // subjectPublicKeyInfo

        let mut tbs = Vec::new();
        write_tlv(&mut tbs, TAG_SEQUENCE, &tbs_body);
        let sig = sign_data(&key_pair.secret, &tbs);
        let mut cert_body = Vec::new();
        cert_body.extend_from_slice(&tbs);
        write_ecdsa_sha256_alg_id(&mut cert_body);
        write_bit_string(&mut cert_body, 0, &sig);
        let mut cert = Vec::new();
        write_tlv(&mut cert, TAG_SEQUENCE, &cert_body);

        assert_eq!(extract_spki_der(&cert).unwrap(), spki_der.as_slice());

        // Trailing byte after valid certificate is rejected.
        let mut trailing = cert.clone();
        trailing.push(0x00);
        assert!(extract_spki_der(&trailing).is_err());

        // Indefinite-length BER encoding is rejected.
        assert!(extract_spki_der(&[0x30, 0x80, 0x00, 0x00]).is_err());

        // Non-minimal long-form length (< 128 encoded as 0x81 0x05) is rejected.
        assert!(extract_spki_der(&[0x30, 0x81, 0x05, 0, 0, 0, 0, 0]).is_err());

        // Truncated input is rejected.
        assert!(extract_spki_der(&cert[..cert.len() - 1]).is_err());
        assert!(extract_spki_der(&[]).is_err());
    }

    #[test]
    fn from_bytes_normalizes_minimal_jdk_pkcs8_private_key() {
        // Verify that a 67-byte PKCS#8 private key (without embedded public key) also loads
        // cleanly and normalizes on deserialization.
        let key_pair = EcKeyPair::generate();
        let identity = TlsIdentity::from_secret_key(&key_pair.secret);
        let minimal_pkcs8 = crate::key_pair::encode_private_key(&key_pair.secret);
        assert_eq!(minimal_pkcs8.len(), 67);

        let mut container = Vec::new();
        container.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut container, identity.certificate_der());
        write_segment(&mut container, &minimal_pkcs8);

        let decoded = TlsIdentity::from_bytes(&container).unwrap();
        assert_eq!(decoded.spki_sha256(), identity.spki_sha256());
        assert_eq!(
            decoded.private_key_pkcs8_der(),
            identity.private_key_pkcs8_der()
        );
    }

    #[test]
    fn rejects_mismatched_and_unsupported_certificate_signature_algorithms() {
        let key_pair = EcKeyPair::generate();
        let identity = TlsIdentity::from_secret_key(&key_pair.secret);

        // Mutate only the outer Certificate.signatureAlgorithm OID (ecdsa-with-SHA256 -> SHA384)
        // while keeping TBSCertificate and signatureValue intact.
        let mut outer_mismatch = identity.certificate_der().to_vec();
        let needle = OID_ECDSA_WITH_SHA256;
        let last_pos = outer_mismatch
            .windows(needle.len())
            .rposition(|window| window == needle)
            .expect("outer signatureAlgorithm OID present");
        outer_mismatch[last_pos + needle.len() - 1] = 0x03; // 1.2.840.10045.4.3.3 (SHA384)

        assert!(matches!(
            extract_spki_der(&outer_mismatch),
            Err(Error::InvalidCertificate(_))
        ));
        assert!(matches!(
            extract_spki_sha256(&outer_mismatch),
            Err(Error::InvalidCertificate(_))
        ));
        let mut mismatch_container = Vec::new();
        mismatch_container.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut mismatch_container, &outer_mismatch);
        write_segment(&mut mismatch_container, identity.private_key_pkcs8_der());
        assert!(matches!(
            TlsIdentity::from_bytes(&mismatch_container),
            Err(Error::InvalidCertificate(_))
        ));

        // Build a structurally valid cert whose inner and outer signatureAlgorithm both declare
        // ecdsa-with-SHA384 (matching each other, but not ECDSA-SHA256): generic SPKI extraction
        // accepts it, while local TlsIdentity::from_bytes rejects the unsupported algorithm.
        const OID_ECDSA_WITH_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03];
        let mut alg_sha384_inner = Vec::new();
        write_tlv(&mut alg_sha384_inner, TAG_OID, OID_ECDSA_WITH_SHA384);
        let mut alg_sha384 = Vec::new();
        write_tlv(&mut alg_sha384, TAG_SEQUENCE, &alg_sha384_inner);

        let spki_der = encode_public_key(&key_pair.public);
        let mut tbs_body = Vec::new();
        write_tlv(&mut tbs_body, TAG_INTEGER, &[0x01]);
        tbs_body.extend_from_slice(&alg_sha384);
        let name = build_common_name("sha384-peer");
        tbs_body.extend_from_slice(&name);
        let mut validity = Vec::new();
        write_tlv(&mut validity, TAG_UTC_TIME, NOT_BEFORE_UTC);
        write_tlv(&mut validity, TAG_GENERALIZED_TIME, NOT_AFTER_GENERALIZED);
        write_tlv(&mut tbs_body, TAG_SEQUENCE, &validity);
        tbs_body.extend_from_slice(&name);
        tbs_body.extend_from_slice(&spki_der);
        let mut tbs = Vec::new();
        write_tlv(&mut tbs, TAG_SEQUENCE, &tbs_body);

        let sig = sign_data(&key_pair.secret, &tbs);
        let mut cert_body = Vec::new();
        cert_body.extend_from_slice(&tbs);
        cert_body.extend_from_slice(&alg_sha384);
        write_bit_string(&mut cert_body, 0, &sig);
        let mut cert = Vec::new();
        write_tlv(&mut cert, TAG_SEQUENCE, &cert_body);

        assert_eq!(extract_spki_der(&cert).unwrap(), spki_der.as_slice());

        let mut unsupported_container = Vec::new();
        unsupported_container.extend_from_slice(&IDENTITY_CONTAINER_VERSION.to_be_bytes());
        write_segment(&mut unsupported_container, &cert);
        write_segment(&mut unsupported_container, identity.private_key_pkcs8_der());
        assert!(matches!(
            TlsIdentity::from_bytes(&unsupported_container),
            Err(Error::InvalidCertificate(_))
        ));
    }

    #[test]
    fn generated_certificate_parses_in_rustls_webpki_and_verifies_ecdsa_signatures() {
        use rustls_pki_types::CertificateDer;
        use webpki::EndEntityCert;

        let identity = TlsIdentity::generate();
        let cert_der = CertificateDer::from(identity.certificate_der());
        let end_entity = EndEntityCert::try_from(&cert_der)
            .expect("rustls-webpki must accept generated X.509 v3 certificate");

        let secret = SecretKey::from_pkcs8_der(identity.private_key_pkcs8_der()).unwrap();
        let message = b"crosspaste-tls-v4-signature-interop";
        let sig = sign_data(&secret, message);
        end_entity
            .verify_signature(webpki::ring::ECDSA_P256_SHA256, message, &sig)
            .expect("webpki must verify ECDSA-P256-SHA256 signature against cert public key");
    }
}
