//! Pure `<host>[:port]` parsing, IPv4/hostname validation, and `HostAndPort` value type shared
//! between `crosspaste-app` and `crosspaste-cli`.

use std::fmt;
use std::net::Ipv4Addr;

/// Default CrossPaste LAN sync port.
pub const DEFAULT_PORT: u16 = 13129;

/// Maximum length of an RFC 1123 hostname (matching Kotlin `NetUtils.MAX_HOSTNAME_LENGTH`).
pub const MAX_HOSTNAME_LENGTH: usize = 253;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostAndPort {
    pub host: String,
    pub port: u16,
}

impl HostAndPort {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    /// `http://host:port/<path>` (Kotlin `buildUrl(hostAndPort)` then `buildUrl(paths)`).
    pub fn url(&self, path: &str) -> String {
        format!("http://{self}/{path}")
    }

    /// `https://host:port/<path>`.
    pub fn https_url(&self, path: &str) -> String {
        format!("https://{self}/{path}")
    }

    /// `https://host:port/<path>` when `use_tls` is `true`, otherwise `http://host:port/<path>`.
    pub fn url_for_tls(&self, path: &str, use_tls: bool) -> String {
        if use_tls {
            self.https_url(path)
        } else {
            self.url(path)
        }
    }
}

impl fmt::Display for HostAndPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') && !self.host.starts_with('[') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

/// Parses an IPv4 literal matching Kotlin `NetUtils.isValidIp`, accepting 1–3 digit decimal
/// octets (`0..=255`, including leading zeros such as `192.168.001.010`).
pub fn parse_lenient_ipv4(host: &str) -> Option<Ipv4Addr> {
    let mut parts = host.split('.');
    let mut octets = [0u8; 4];
    for slot in &mut octets {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value: u16 = part.parse().ok()?;
        if value > 255 {
            return None;
        }
        *slot = value as u8;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Ipv4Addr::from(octets))
}

/// Returns `true` if `host` is a valid IPv4 literal (matching Kotlin `NetUtils.isValidIp`).
pub fn is_valid_ip(host: &str) -> bool {
    parse_lenient_ipv4(host).is_some()
}

/// Returns `true` if `host` is a valid RFC 1123 hostname (not an IP literal).
///
/// Requires at least one ASCII letter so a malformed all-numeric string like `"999.1.2.3"` is
/// never mistaken for a hostname (matching Kotlin `NetUtils.isValidHostname`).
pub fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_HOSTNAME_LENGTH {
        return false;
    }
    let mut has_letter = false;
    for label in host.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return false;
        }
        if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return false;
        }
        for &b in bytes {
            if b.is_ascii_alphabetic() {
                has_letter = true;
            } else if !b.is_ascii_digit() && b != b'-' {
                return false;
            }
        }
    }
    has_letter
}

/// Accepts either an IPv4 literal or an RFC 1123 hostname (matching Kotlin `NetUtils.isValidHost`).
pub fn is_valid_host(host: &str) -> bool {
    is_valid_ip(host) || is_valid_hostname(host)
}

/// Canonicalizes a validated host string for dialing and interface matching: strips leading
/// zeros from IPv4 octets (`192.168.001.010` -> `192.168.1.10`) while leaving hostnames untouched.
pub fn normalize_host(host: &str) -> String {
    match parse_lenient_ipv4(host) {
        Some(ipv4) => ipv4.to_string(),
        None => host.to_owned(),
    }
}

/// Parses a user-supplied `<host>[:port]` manual target into a normalized [`HostAndPort`].
///
/// Accepts IPv4 literals (stripping leading octet zeros, e.g. `192.168.001.010` ->
/// `192.168.1.10`) or RFC 1123 hostnames (`myhost.local`, `ubuntu.orb.local`, `localhost`),
/// with an optional `:port` in `1..=65535` (defaulting to [`DEFAULT_PORT`]).
///
/// Rejects schemes (`http://...`), paths, credentials, whitespace, IPv6 literals, and
/// non-digit or out-of-range ports.
pub fn parse_manual_address(input: &str) -> Result<HostAndPort, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("address must not be empty; expected <host>[:port]".to_owned());
    }
    if trimmed.contains("://") {
        return Err(format!(
            "invalid address '{trimmed}': omit the scheme and pass <host>[:port]"
        ));
    }

    let (raw_host, raw_port) = match trimmed.split_once(':') {
        Some((host, port)) => {
            if port.contains(':') {
                return Err(format!(
                    "invalid address '{trimmed}': expected <host>[:port] with an IPv4 address or hostname"
                ));
            }
            (host, Some(port))
        }
        None => (trimmed, None),
    };

    if raw_host.is_empty() || !is_valid_host(raw_host) {
        return Err(format!(
            "invalid host in '{trimmed}': expected an IPv4 address or hostname"
        ));
    }

    let port = match raw_port {
        None => DEFAULT_PORT,
        Some(port_str) => {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!(
                    "invalid port in '{trimmed}': expected a port number between 1 and 65535"
                ));
            }
            match port_str.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    return Err(format!(
                        "invalid port in '{trimmed}': expected a port number between 1 and 65535"
                    ));
                }
            }
        }
    };

    Ok(HostAndPort::new(normalize_host(raw_host), port))
}
