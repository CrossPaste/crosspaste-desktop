//! Frozen `crosspaste://pair?v=1&...` QR pairing URI codec (see `docs/pairing-v3-qr-uri.md`).
//!
//! Wire syntax:
//! `crosspaste://pair?v=1&id=<appInstanceId>&p=<port>&h=<hosts>&qid=<qrTokenId>&s=<qrSecret>&k=<signKeyFp>[&t=<tlsSpki>][&n=<deviceName>][&pl=<platform>]`
//!
//! Security properties enforced by this module:
//! - Hard 1024-byte ceiling on incoming URIs.
//! - Duplicate query keys are rejected (prevents URI parameter pollution across parsers).
//! - Unpadded canonical Base64URL (`[A-Za-z0-9_-]`) for binary fields (`qid`, `s`, `k`, `t`).
//! - Strict RFC 3986 percent-encoding (`%20`, never `+`-as-space).
//! - Host list accepts only routable IPv4 / non-link-local IPv6 literals (rejects hostnames,
//!   loopback, unspecified, multicast, `fe80::/10`, and IPv4-mapped / IPv4-compatible IPv6).
//! - Future versions (`v > 1`) fail with [`QrUriDecodeError::UnsupportedVersion`] before checking
//!   v1-specific parameters so scanners can show an explicit upgrade prompt.
//! - [`QrPairingUriV1`]'s `Debug` implementation and [`redact_qr_uri`] always redact `s`.

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::platform::Platform;

pub const QR_URI_SCHEME: &str = "crosspaste";
pub const QR_URI_HOST: &str = "pair";
pub const QR_URI_PREFIX: &str = "crosspaste://pair?";
pub const QR_URI_VERSION_V1: u32 = 1;

pub const MAX_QR_URI_BYTES: usize = 1024;
pub const MAX_QR_URI_HOSTS: usize = 4;
pub const MAX_QR_URI_APP_INSTANCE_ID_UTF16: usize = 64;
pub const MAX_QR_URI_DEVICE_NAME_UTF16: usize = 64;
pub const MAX_QR_URI_DEVICE_NAME_ENCODE_UTF8: usize = 32;
pub const MAX_QR_URI_PLATFORM_LEN: usize = 16;

pub const QR_TOKEN_ID_LEN: usize = 8;
pub const QR_SECRET_RAW_LEN: usize = 16;
pub const QR_SECRET_BASE64URL_LEN: usize = 22;
pub const QR_SIGN_KEY_FP_LEN: usize = 32;
pub const QR_TLS_SPKI_LEN: usize = 32;

#[derive(Clone, PartialEq, Eq)]
pub struct QrPairingUriV1 {
    pub version: u32,
    pub app_instance_id: String,
    pub port: u16,
    pub hosts: Vec<String>,
    pub qr_token_id: [u8; QR_TOKEN_ID_LEN],
    /// Canonical 22-char unpadded Base64URL encoding of the 128-bit QR PAKE secret.
    pub qr_secret: String,
    /// Full 32-byte SHA-256 fingerprint of the acceptor's long-term signing public key.
    pub sign_key_fingerprint: [u8; QR_SIGN_KEY_FP_LEN],
    /// Optional 32-byte SHA-256 fingerprint of the acceptor's TLS certificate SPKI.
    pub tls_spki_sha256: Option<[u8; QR_TLS_SPKI_LEN]>,
    pub device_name: Option<String>,
    pub platform: Option<String>,
}

impl fmt::Debug for QrPairingUriV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrPairingUriV1")
            .field("version", &self.version)
            .field("app_instance_id", &self.app_instance_id)
            .field("port", &self.port)
            .field("hosts", &self.hosts)
            .field("qr_token_id", &hex(&self.qr_token_id))
            .field("qr_secret", &"[REDACTED]")
            .field("sign_key_fingerprint", &hex(&self.sign_key_fingerprint))
            .field(
                "tls_spki_sha256",
                &self.tls_spki_sha256.as_ref().map(|b| hex(b)),
            )
            .field("device_name", &self.device_name)
            .field("platform", &self.platform)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrUriDecodeError {
    TooLong,
    InvalidSchemeOrHost,
    UnsupportedVersion(u32),
    DuplicateParameter(String),
    MissingParameter(&'static str),
    InvalidParameter(&'static str),
}

impl fmt::Display for QrUriDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "QR pairing URI exceeds {MAX_QR_URI_BYTES} bytes"),
            Self::InvalidSchemeOrHost => {
                f.write_str("QR pairing URI must use crosspaste://pair?<query>")
            }
            Self::UnsupportedVersion(v) => {
                write!(
                    f,
                    "QR pairing URI version {v} is newer than supported v{QR_URI_VERSION_V1}"
                )
            }
            Self::DuplicateParameter(key) => {
                write!(f, "duplicate query parameter '{key}' in QR pairing URI")
            }
            Self::MissingParameter(key) => {
                write!(
                    f,
                    "missing required query parameter '{key}' in QR pairing URI"
                )
            }
            Self::InvalidParameter(key) => {
                write!(f, "invalid query parameter '{key}' in QR pairing URI")
            }
        }
    }
}

impl std::error::Error for QrUriDecodeError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrUriEncodeError {
    InvalidField(&'static str),
    TooLong,
}

impl fmt::Display for QrUriEncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidField(field) => write!(f, "invalid QR pairing URI field '{field}'"),
            Self::TooLong => write!(f, "encoded QR pairing URI exceeds {MAX_QR_URI_BYTES} bytes"),
        }
    }
}

impl std::error::Error for QrUriEncodeError {}

/// Returns true when `raw` starts with the `crosspaste://pair?` URI prefix.
pub fn is_qr_pairing_uri(raw: &str) -> bool {
    raw.starts_with(QR_URI_PREFIX)
}

/// Encodes `bytes` as canonical unpadded Base64URL (`[A-Za-z0-9_-]`).
pub fn base64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Generates a canonical 22-char Base64URL QR PAKE secret from 16 cryptographically random bytes.
pub fn encode_qr_secret(raw: &[u8; QR_SECRET_RAW_LEN]) -> String {
    base64url_encode(raw)
}

/// Encodes a [`QrPairingUriV1`] into its canonical `crosspaste://pair?v=1&...` string.
pub fn encode(uri: &QrPairingUriV1) -> Result<String, QrUriEncodeError> {
    if uri.version != QR_URI_VERSION_V1 {
        return Err(QrUriEncodeError::InvalidField("v"));
    }
    if !is_valid_app_instance_id(&uri.app_instance_id) {
        return Err(QrUriEncodeError::InvalidField("id"));
    }
    if uri.port == 0 {
        return Err(QrUriEncodeError::InvalidField("p"));
    }
    if uri.hosts.is_empty() || uri.hosts.len() > MAX_QR_URI_HOSTS {
        return Err(QrUriEncodeError::InvalidField("h"));
    }
    let mut normalized_hosts = Vec::with_capacity(uri.hosts.len());
    for host in &uri.hosts {
        let Some(ip) = parse_routable_ip(host) else {
            return Err(QrUriEncodeError::InvalidField("h"));
        };
        normalized_hosts.push(ip.to_string());
    }
    if decode_fixed_base64url::<QR_SECRET_RAW_LEN>(&uri.qr_secret).is_none() {
        return Err(QrUriEncodeError::InvalidField("s"));
    }
    if let Some(name) = &uri.device_name
        && !is_valid_device_name(name)
    {
        return Err(QrUriEncodeError::InvalidField("n"));
    }
    if let Some(platform) = &uri.platform
        && !is_valid_platform(platform)
    {
        return Err(QrUriEncodeError::InvalidField("pl"));
    }

    let mut out = String::with_capacity(280);
    out.push_str(QR_URI_PREFIX);
    out.push_str("v=");
    out.push_str(&uri.version.to_string());
    out.push_str("&id=");
    percent_encode_into(&uri.app_instance_id, &mut out);
    out.push_str("&p=");
    out.push_str(&uri.port.to_string());
    out.push_str("&h=");
    for (idx, host) in normalized_hosts.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(host);
    }
    out.push_str("&qid=");
    out.push_str(&base64url_encode(&uri.qr_token_id));
    out.push_str("&s=");
    out.push_str(&uri.qr_secret);
    out.push_str("&k=");
    out.push_str(&base64url_encode(&uri.sign_key_fingerprint));
    if let Some(spki) = &uri.tls_spki_sha256 {
        out.push_str("&t=");
        out.push_str(&base64url_encode(spki));
    }
    if let Some(name) = &uri.device_name {
        out.push_str("&n=");
        percent_encode_into(name, &mut out);
    }
    if let Some(platform) = &uri.platform {
        out.push_str("&pl=");
        out.push_str(platform);
    }

    if out.len() > MAX_QR_URI_BYTES {
        return Err(QrUriEncodeError::TooLong);
    }
    Ok(out)
}

/// Strictly decodes a `crosspaste://pair?v=1&...` QR pairing URI.
pub fn decode(raw: &str) -> Result<QrPairingUriV1, QrUriDecodeError> {
    if raw.len() > MAX_QR_URI_BYTES {
        return Err(QrUriDecodeError::TooLong);
    }
    if !raw.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(QrUriDecodeError::InvalidSchemeOrHost);
    }
    if raw.contains('#') {
        return Err(QrUriDecodeError::InvalidSchemeOrHost);
    }
    let Some(query) = raw.strip_prefix(QR_URI_PREFIX) else {
        return Err(QrUriDecodeError::InvalidSchemeOrHost);
    };
    if query.is_empty() {
        return Err(QrUriDecodeError::MissingParameter("v"));
    }

    let mut seen = HashSet::new();
    let mut v_raw = None;
    let mut id_raw = None;
    let mut p_raw = None;
    let mut h_raw = None;
    let mut qid_raw = None;
    let mut s_raw = None;
    let mut k_raw = None;
    let mut t_raw = None;
    let mut n_raw = None;
    let mut pl_raw = None;

    for pair in query.split('&') {
        if pair.is_empty() {
            return Err(QrUriDecodeError::InvalidParameter("query"));
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err(QrUriDecodeError::InvalidParameter("query"));
        };
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(QrUriDecodeError::InvalidParameter("query"));
        }
        if !seen.insert(key) {
            return Err(QrUriDecodeError::DuplicateParameter(key.to_owned()));
        }
        match key {
            "v" => v_raw = Some(value),
            "id" => id_raw = Some(value),
            "p" => p_raw = Some(value),
            "h" => h_raw = Some(value),
            "qid" => qid_raw = Some(value),
            "s" => s_raw = Some(value),
            "k" => k_raw = Some(value),
            "t" => t_raw = Some(value),
            "n" => n_raw = Some(value),
            "pl" => pl_raw = Some(value),
            _ => {}
        }
    }

    // Validate `v` before v1-specific parameters so future versions always surface an explicit
    // `UnsupportedVersion` error even if their parameter set changes.
    let v_str = v_raw.ok_or(QrUriDecodeError::MissingParameter("v"))?;
    let version =
        parse_canonical_positive_u32(v_str).ok_or(QrUriDecodeError::InvalidParameter("v"))?;
    if version > QR_URI_VERSION_V1 {
        return Err(QrUriDecodeError::UnsupportedVersion(version));
    }

    let id_encoded = id_raw.ok_or(QrUriDecodeError::MissingParameter("id"))?;
    let app_instance_id =
        percent_decode(id_encoded).ok_or(QrUriDecodeError::InvalidParameter("id"))?;
    if !is_valid_app_instance_id(&app_instance_id) {
        return Err(QrUriDecodeError::InvalidParameter("id"));
    }

    let p_str = p_raw.ok_or(QrUriDecodeError::MissingParameter("p"))?;
    let port_u32 =
        parse_canonical_positive_u32(p_str).ok_or(QrUriDecodeError::InvalidParameter("p"))?;
    let port = u16::try_from(port_u32).map_err(|_| QrUriDecodeError::InvalidParameter("p"))?;

    let h_encoded = h_raw.ok_or(QrUriDecodeError::MissingParameter("h"))?;
    let h_decoded = percent_decode(h_encoded).ok_or(QrUriDecodeError::InvalidParameter("h"))?;
    let mut hosts = Vec::new();
    let mut host_seen = HashSet::new();
    for entry in h_decoded.split(',') {
        if entry.is_empty() {
            return Err(QrUriDecodeError::InvalidParameter("h"));
        }
        let ip = parse_routable_ip(entry).ok_or(QrUriDecodeError::InvalidParameter("h"))?;
        let canonical = ip.to_string();
        if host_seen.insert(canonical.clone()) {
            hosts.push(canonical);
        }
    }
    if hosts.is_empty() || hosts.len() > MAX_QR_URI_HOSTS {
        return Err(QrUriDecodeError::InvalidParameter("h"));
    }

    let qid_str = qid_raw.ok_or(QrUriDecodeError::MissingParameter("qid"))?;
    let qr_token_id = decode_fixed_base64url::<QR_TOKEN_ID_LEN>(qid_str)
        .ok_or(QrUriDecodeError::InvalidParameter("qid"))?;

    let s_str = s_raw.ok_or(QrUriDecodeError::MissingParameter("s"))?;
    decode_fixed_base64url::<QR_SECRET_RAW_LEN>(s_str)
        .ok_or(QrUriDecodeError::InvalidParameter("s"))?;
    let qr_secret = s_str.to_owned();

    let k_str = k_raw.ok_or(QrUriDecodeError::MissingParameter("k"))?;
    let sign_key_fingerprint = decode_fixed_base64url::<QR_SIGN_KEY_FP_LEN>(k_str)
        .ok_or(QrUriDecodeError::InvalidParameter("k"))?;

    let tls_spki_sha256 = match t_raw {
        Some(t_str) => Some(
            decode_fixed_base64url::<QR_TLS_SPKI_LEN>(t_str)
                .ok_or(QrUriDecodeError::InvalidParameter("t"))?,
        ),
        None => None,
    };

    let device_name = match n_raw {
        Some(n_encoded) => {
            let decoded =
                percent_decode(n_encoded).ok_or(QrUriDecodeError::InvalidParameter("n"))?;
            if !is_valid_device_name(&decoded) {
                return Err(QrUriDecodeError::InvalidParameter("n"));
            }
            Some(decoded)
        }
        None => None,
    };

    let platform = match pl_raw {
        Some(pl_str) => {
            if !is_valid_platform(pl_str) {
                return Err(QrUriDecodeError::InvalidParameter("pl"));
            }
            Some(pl_str.to_owned())
        }
        None => None,
    };

    Ok(QrPairingUriV1 {
        version,
        app_instance_id,
        port,
        hosts,
        qr_token_id,
        qr_secret,
        sign_key_fingerprint,
        tls_spki_sha256,
        device_name,
        platform,
    })
}

/// Filters, prioritizes, deduplicates, and caps local interface addresses for QR URI `h`.
///
/// Priority order:
/// 1. RFC 1918 private IPv4 (`192.168.0.0/16`, `10.0.0.0/8`, `172.16.0.0/12`)
/// 2. CGNAT / Tailscale IPv4 (`100.64.0.0/10`)
/// 3. Other routable IPv4
/// 4. Routable IPv6 (global unicast / ULA `fc00::/7`; excludes loopback & `fe80::/10`)
pub fn select_qr_hosts<'a>(addresses: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut ranked: Vec<(u8, usize, String)> = Vec::new();
    let mut seen = HashSet::new();
    for (index, addr) in addresses.into_iter().enumerate() {
        let Some(ip) = parse_routable_ip(addr) else {
            continue;
        };
        let canonical = ip.to_string();
        if !seen.insert(canonical.clone()) {
            continue;
        }
        ranked.push((ip_priority(ip), index, canonical));
    }
    ranked.sort_by_key(|(priority, index, _)| (*priority, *index));
    ranked
        .into_iter()
        .take(MAX_QR_URI_HOSTS)
        .map(|(_, _, host)| host)
        .collect()
}

/// Maps a CrossPaste wire [`Platform::name`] to the compact lowercase QR URI `pl` token.
pub fn normalize_qr_platform(platform_name: &str) -> Option<&'static str> {
    match platform_name {
        Platform::MACOS => Some("macos"),
        Platform::WINDOWS => Some("windows"),
        Platform::LINUX => Some("linux"),
        Platform::ANDROID => Some("android"),
        Platform::IPHONE | Platform::IPAD => Some("ios"),
        _ => None,
    }
}

/// Sanitizes and truncates a local device name to fit compactly in QR URI `n`
/// (at most [`MAX_QR_URI_DEVICE_NAME_ENCODE_UTF8`] UTF-8 bytes on a char boundary).
pub fn truncate_qr_device_name(name: &str) -> Option<String> {
    let cleaned: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    if cleaned.is_empty() {
        return None;
    }
    let mut end = 0;
    for (idx, ch) in cleaned.char_indices() {
        let next = idx + ch.len_utf8();
        if next > MAX_QR_URI_DEVICE_NAME_ENCODE_UTF8 {
            break;
        }
        end = next;
    }
    let truncated = cleaned[..end].trim();
    (!truncated.is_empty()).then(|| truncated.to_owned())
}

/// Returns a log-safe summary of a raw `crosspaste://pair?...` URI with `s` always redacted.
pub fn redact_qr_uri(raw: &str) -> String {
    let Some(query) = raw.strip_prefix(QR_URI_PREFIX) else {
        return "[REDACTED_QR_PAYLOAD]".to_owned();
    };
    let mut out = String::from(QR_URI_PREFIX);
    for (idx, pair) in query.split('&').enumerate() {
        if idx > 0 {
            out.push('&');
        }
        match pair.split_once('=') {
            Some(("s", _)) => out.push_str("s=[REDACTED]"),
            Some((k, v)) => {
                out.push_str(k);
                out.push('=');
                out.push_str(v);
            }
            None => out.push_str(pair),
        }
    }
    out
}

fn ip_priority(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(v4) if v4.is_private() => 0,
        IpAddr::V4(v4) if is_cgnat_ipv4(v4) => 1,
        IpAddr::V4(_) => 2,
        IpAddr::V6(_) => 3,
    }
}

fn is_cgnat_ipv4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn parse_routable_ip(text: &str) -> Option<IpAddr> {
    if text.is_empty() || text.contains('%') || text.starts_with('[') || text.ends_with(']') {
        return None;
    }
    let ip: IpAddr = text.parse().ok()?;
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_link_local()
            {
                return None;
            }
            Some(IpAddr::V4(v4))
        }
        IpAddr::V6(v6) => {
            if is_non_routable_ipv6(v6) {
                return None;
            }
            Some(IpAddr::V6(v6))
        }
    }
}

fn is_non_routable_ipv6(v6: Ipv6Addr) -> bool {
    let seg0 = v6.segments()[0];
    let is_unicast_link_local = (seg0 & 0xffc0) == 0xfe80;
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || is_unicast_link_local
        || v6.to_ipv4_mapped().is_some()
        || v6.to_ipv4().is_some()
}

fn parse_canonical_positive_u32(s: &str) -> Option<u32> {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok().filter(|&v| v > 0)
}

fn decode_fixed_base64url<const N: usize>(raw: &str) -> Option<[u8; N]> {
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw).ok()?;
    let array: [u8; N] = bytes.try_into().ok()?;
    // Verify canonical encoding (no non-zero trailing padding bits).
    if URL_SAFE_NO_PAD.encode(array) != raw {
        return None;
    }
    Some(array)
}

fn is_valid_app_instance_id(id: &str) -> bool {
    let utf16 = id.encode_utf16().count();
    (1..=MAX_QR_URI_APP_INSTANCE_ID_UTF16).contains(&utf16) && !id.chars().any(char::is_control)
}

fn is_valid_device_name(name: &str) -> bool {
    let utf16 = name.encode_utf16().count();
    (1..=MAX_QR_URI_DEVICE_NAME_UTF16).contains(&utf16) && !name.chars().any(char::is_control)
}

fn is_valid_platform(platform: &str) -> bool {
    (1..=MAX_QR_URI_PLATFORM_LEN).contains(&platform.len())
        && platform
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn percent_encode_into(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn unhex<const N: usize>(s: &str) -> [u8; N] {
        assert_eq!(s.len(), N * 2);
        let mut out = [0u8; N];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    #[test]
    fn matches_frozen_golden_vectors() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/pairing_v3_qr_vectors.json"
        ))
        .unwrap();
        let uri_section = &fixture["uri"];

        let full = &uri_section["fullTls"];
        let full_uri = QrPairingUriV1 {
            version: full["version"].as_u64().unwrap() as u32,
            app_instance_id: full["appInstanceId"].as_str().unwrap().to_owned(),
            port: full["port"].as_u64().unwrap() as u16,
            hosts: full["hosts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            qr_token_id: unhex::<8>(full["qrTokenIdHex"].as_str().unwrap()),
            qr_secret: full["qrSecretBase64Url"].as_str().unwrap().to_owned(),
            sign_key_fingerprint: unhex::<32>(full["signKeyFingerprintHex"].as_str().unwrap()),
            tls_spki_sha256: Some(unhex::<32>(full["tlsSpkiSha256Hex"].as_str().unwrap())),
            device_name: Some(full["deviceName"].as_str().unwrap().to_owned()),
            platform: Some(full["platform"].as_str().unwrap().to_owned()),
        };
        let expected_full = full["encoded"].as_str().unwrap();
        assert_eq!(encode(&full_uri).unwrap(), expected_full);
        assert_eq!(decode(expected_full).unwrap(), full_uri);
        assert_eq!(
            decode(uri_section["percentEncodedHostsVariant"].as_str().unwrap()).unwrap(),
            full_uri
        );

        let minimal = &uri_section["minimalNoTls"];
        let minimal_uri = QrPairingUriV1 {
            version: minimal["version"].as_u64().unwrap() as u32,
            app_instance_id: minimal["appInstanceId"].as_str().unwrap().to_owned(),
            port: minimal["port"].as_u64().unwrap() as u16,
            hosts: minimal["hosts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            qr_token_id: unhex::<8>(minimal["qrTokenIdHex"].as_str().unwrap()),
            qr_secret: minimal["qrSecretBase64Url"].as_str().unwrap().to_owned(),
            sign_key_fingerprint: unhex::<32>(minimal["signKeyFingerprintHex"].as_str().unwrap()),
            tls_spki_sha256: None,
            device_name: None,
            platform: None,
        };
        let expected_minimal = minimal["encoded"].as_str().unwrap();
        assert_eq!(encode(&minimal_uri).unwrap(), expected_minimal);
        assert_eq!(decode(expected_minimal).unwrap(), minimal_uri);

        assert_eq!(
            decode(uri_section["unsupportedFutureVersion"].as_str().unwrap()),
            Err(QrUriDecodeError::UnsupportedVersion(2))
        );

        for rejected in uri_section["rejected"].as_array().unwrap() {
            let raw = rejected.as_str().unwrap();
            assert!(decode(raw).is_err(), "expected rejection for: {raw}");
        }
    }

    #[test]
    fn round_trips_plus_and_unicode_device_names_without_form_decoding() {
        let uri = QrPairingUriV1 {
            version: QR_URI_VERSION_V1,
            app_instance_id: "inst-cpp".into(),
            port: 13129,
            hosts: vec!["192.168.1.9".into()],
            qr_token_id: [1; 8],
            qr_secret: encode_qr_secret(&[2; 16]),
            sign_key_fingerprint: [3; 32],
            tls_spki_sha256: None,
            device_name: Some("C++ 开发机".into()),
            platform: Some("linux".into()),
        };
        let encoded = encode(&uri).unwrap();
        assert!(encoded.contains("C%2B%2B%20"));
        assert_eq!(decode(&encoded).unwrap(), uri);
    }

    #[test]
    fn ignores_unknown_optional_params_in_v1_and_redacts_secret_in_debug_and_logs() {
        let base = "crosspaste://pair?v=1&id=acc-inst-001&p=13129&h=192.168.1.42&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk";
        let with_ext = format!("{base}&futureHint=hello");
        let parsed = decode(&with_ext).unwrap();
        assert_eq!(parsed.app_instance_id, "acc-inst-001");

        let debug = format!("{parsed:?}");
        assert!(!debug.contains("EBESExQVFhcYGRobHB0eHw"));
        assert!(debug.contains("[REDACTED]"));

        let redacted = redact_qr_uri(base);
        assert!(!redacted.contains("EBESExQVFhcYGRobHB0eHw"));
        assert!(redacted.contains("s=[REDACTED]"));
        assert_eq!(redact_qr_uri("not-a-uri"), "[REDACTED_QR_PAYLOAD]");
    }

    #[test]
    fn rejects_oversized_non_canonical_base64_and_duplicate_keys() {
        let oversized = format!(
            "crosspaste://pair?v=1&id=a&p=13129&h=192.168.1.1&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk&extra={}",
            "x".repeat(MAX_QR_URI_BYTES)
        );
        assert_eq!(decode(&oversized), Err(QrUriDecodeError::TooLong));

        // 8 bytes = 64 bits -> 11 base64url chars = 66 bits; last char's bottom 2 bits must be 0.
        // 'obLD1OX2Bxg' ends in 'g' (index 32 = 0b100000); changing to 'h' (0b100001) sets a
        // non-zero trailing bit and must be rejected.
        let non_canonical = "crosspaste://pair?v=1&id=acc&p=13129&h=192.168.1.1&qid=obLD1OX2Bxh&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk";
        assert_eq!(
            decode(non_canonical),
            Err(QrUriDecodeError::InvalidParameter("qid"))
        );

        let dup_s = "crosspaste://pair?v=1&id=acc&p=13129&h=192.168.1.1&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk";
        assert_eq!(
            decode(dup_s),
            Err(QrUriDecodeError::DuplicateParameter("s".into()))
        );
    }

    #[test]
    fn select_qr_hosts_filters_and_prioritizes_routable_addresses() {
        let selected = select_qr_hosts([
            "127.0.0.1",
            "fe80::1",
            "::1",
            "0.0.0.0",
            "169.254.1.2",
            "224.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
            "::ffff:192.168.1.42",
            "::127.0.0.1",
            "not-an-ip",
            "fd7a:115c:a1e0::1",
            "100.80.1.2",
            "192.168.1.42",
            "192.168.1.42",
            "10.0.0.5",
            "8.8.8.8",
            "2001:db8::1",
        ]);
        assert_eq!(
            selected,
            vec!["192.168.1.42", "10.0.0.5", "100.80.1.2", "8.8.8.8"]
        );
    }

    #[test]
    fn rejects_ipv4_mapped_and_ipv4_compatible_ipv6_hosts_in_encode_and_decode() {
        let rejected_hosts = [
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
            "::ffff:192.168.1.42",
            "::ffff:7f00:1",
            "::127.0.0.1",
            "::169.254.169.254",
            "::7f00:1",
        ];

        for host in rejected_hosts {
            let uri = QrPairingUriV1 {
                version: QR_URI_VERSION_V1,
                app_instance_id: "acc-inst-001".into(),
                port: 13129,
                hosts: vec![host.into()],
                qr_token_id: [1; 8],
                qr_secret: encode_qr_secret(&[2; 16]),
                sign_key_fingerprint: [3; 32],
                tls_spki_sha256: None,
                device_name: None,
                platform: None,
            };
            assert_eq!(
                encode(&uri),
                Err(QrUriEncodeError::InvalidField("h")),
                "encode should reject host {host}"
            );

            let raw = format!(
                "crosspaste://pair?v=1&id=acc-inst-001&p=13129&h={host}&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk"
            );
            assert_eq!(
                decode(&raw),
                Err(QrUriDecodeError::InvalidParameter("h")),
                "decode should reject host {host}"
            );
        }

        // Percent-encoded IPv4-mapped loopback must also be rejected.
        let encoded_mapped = "crosspaste://pair?v=1&id=acc-inst-001&p=13129&h=%3A%3Affff%3A127.0.0.1&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk";
        assert_eq!(
            decode(encoded_mapped),
            Err(QrUriDecodeError::InvalidParameter("h"))
        );
    }

    #[test]
    fn truncate_qr_device_name_respects_utf8_boundaries_and_strips_controls() {
        assert_eq!(
            truncate_qr_device_name("  Mac\nBook  "),
            Some("MacBook".into())
        );
        let long_cjk = "测试设备名称一二三四五六七八九十"; // 16 * 3 = 48 bytes
        let truncated = truncate_qr_device_name(long_cjk).unwrap();
        assert!(truncated.len() <= MAX_QR_URI_DEVICE_NAME_ENCODE_UTF8);
        assert_eq!(truncated, "测试设备名称一二三四"); // 10 * 3 = 30 bytes
    }
}
