//! The network layer: ports of `app/.../net/*` (client APIs, paste client, paste server and
//! routes), `utils/ResponseUtils`, and `utils/HostAndPort` in crosspaste-desktop.

pub mod client_api;
pub mod client_error;
pub mod manual_add;
pub mod mdns;
pub mod network_interface;
pub mod paste_client;
pub mod plugin;
pub mod resources_client;
pub mod response;
pub mod sync_api;
pub mod sync_info_advertiser;
pub mod sync_info_factory;
pub mod telnet_helper;
pub mod tls;
pub mod ws;

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, ToSocketAddrs};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{Semaphore, watch};

/// Maximum length of an RFC 1123 hostname (matching Kotlin `NetUtils.MAX_HOSTNAME_LENGTH`).
pub const MAX_HOSTNAME_LENGTH: usize = 253;

const MAX_CONCURRENT_DNS_LOOKUPS: usize = 4;

type InFlightDnsMap = HashMap<String, watch::Receiver<Option<Vec<String>>>>;

fn dns_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_DNS_LOOKUPS)))
}

fn in_flight_dns_lookups() -> &'static Arc<Mutex<InFlightDnsMap>> {
    static MAP: OnceLock<Arc<Mutex<InFlightDnsMap>>> = OnceLock::new();
    MAP.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

/// Parses an IPv4 literal matching Kotlin `NetUtils.isValidIp`, accepting 1–3 digit decimal
/// octets (`0..=255`, including leading zeros such as `192.168.001.010`).
fn parse_lenient_ipv4(host: &str) -> Option<Ipv4Addr> {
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

/// Normalizes an observed peer IP string into a non-loopback, non-unspecified IPv4 literal
/// suitable as a return-connection candidate, or returns `None` if not usable.
/// Unwraps IPv4-mapped IPv6 addresses (e.g. `::ffff:100.64.0.1` -> `100.64.0.1`).
///
/// Port of Kotlin `NetUtils.normalizeRoutableIpv4`.
pub fn normalize_routable_ipv4(address: Option<&str>) -> Option<String> {
    let trimmed = address?.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .unwrap_or(trimmed)
        .strip_suffix(']')
        .unwrap_or_else(|| trimmed.strip_prefix('[').unwrap_or(trimmed));
    let candidate =
        if unbracketed.len() >= 7 && unbracketed.as_bytes()[..7].eq_ignore_ascii_case(b"::ffff:") {
            &unbracketed[7..]
        } else {
            unbracketed
        };
    let ipv4 = parse_lenient_ipv4(candidate)?;
    if ipv4.is_unspecified() || ipv4.is_loopback() {
        return None;
    }
    Some(ipv4.to_string())
}

/// Resolves `host` to all distinct routable IPv4 literals returned by OS DNS (preserving order)
/// with bounded concurrency (`4`) and in-flight deduplication per lowercase hostname, so stalled
/// OS lookups cannot saturate blocking threads while callers wrapped in `tokio::time::timeout`
/// unwind immediately (Kotlin `#5386`).
pub async fn resolve_hostname_to_ipv4s(host: &str) -> Vec<String> {
    resolve_hostname_to_ipv4s_with(host, in_flight_dns_lookups(), dns_semaphore(), |target| {
        let Ok(addrs) = (target.as_str(), 0u16).to_socket_addrs() else {
            return Vec::new();
        };
        let mut unique = Vec::new();
        for addr in addrs {
            let ip_str = addr.ip().to_string();
            if let Some(routable) = normalize_routable_ipv4(Some(&ip_str))
                && !unique.contains(&routable)
            {
                unique.push(routable);
            }
        }
        unique
    })
    .await
}

pub(crate) async fn resolve_hostname_to_ipv4s_with<F>(
    host: &str,
    in_flight: &Arc<Mutex<InFlightDnsMap>>,
    semaphore: &Arc<Semaphore>,
    lookup_blocking: F,
) -> Vec<String>
where
    F: FnOnce(String) -> Vec<String> + Send + 'static,
{
    let key = host.to_ascii_lowercase();
    let mut rx = {
        let mut map = in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            existing.clone()
        } else {
            let (tx, rx) = watch::channel(None);
            map.insert(key.clone(), rx.clone());
            let created_rx = rx.clone();
            let in_flight = Arc::clone(in_flight);
            let semaphore = Arc::clone(semaphore);
            let target = host.to_owned();
            tokio::spawn(async move {
                let resolved = match semaphore.acquire_owned().await {
                    Ok(_permit) => tokio::task::spawn_blocking(move || lookup_blocking(target))
                        .await
                        .unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                let _ = tx.send(Some(resolved));
                let mut map = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if map
                    .get(&key)
                    .is_some_and(|entry| entry.same_channel(&created_rx))
                {
                    map.remove(&key);
                }
            });
            rx
        }
    };

    loop {
        if let Some(value) = rx.borrow().clone() {
            return value;
        }
        if rx.changed().await.is_err() {
            return Vec::new();
        }
    }
}

/// Kotlin `HostAndPort`: where a peer's paste server listens.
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

/// `host:port`, with an IPv6 literal in brackets.
impl fmt::Display for HostAndPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') && !self.host.starts_with('[') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_brackets_ipv6_literals() {
        assert_eq!(
            HostAndPort::new("192.168.1.2", 13129).url("sync/pairing/v3/intent"),
            "http://192.168.1.2:13129/sync/pairing/v3/intent"
        );
        assert_eq!(
            HostAndPort::new("fe80::1", 80).url("a"),
            "http://[fe80::1]:80/a"
        );
        assert_eq!(
            HostAndPort::new("192.168.1.2", 13129).https_url("sync/telnet"),
            "https://192.168.1.2:13129/sync/telnet"
        );
        assert_eq!(
            HostAndPort::new("fe80::1", 80).https_url("a"),
            "https://[fe80::1]:80/a"
        );
        assert_eq!(
            HostAndPort::new("192.168.1.2", 13129).url_for_tls("sync/heartbeat", true),
            "https://192.168.1.2:13129/sync/heartbeat"
        );
        assert_eq!(
            HostAndPort::new("192.168.1.2", 13129).url_for_tls("sync/heartbeat", false),
            "http://192.168.1.2:13129/sync/heartbeat"
        );
    }

    #[test]
    fn normalize_routable_ipv4_handles_plain_mapped_loopback_and_invalid() {
        assert_eq!(
            normalize_routable_ipv4(Some("100.64.0.1")),
            Some("100.64.0.1".into())
        );
        assert_eq!(
            normalize_routable_ipv4(Some("  ::ffff:100.64.0.2  ")),
            Some("100.64.0.2".into())
        );
        assert_eq!(
            normalize_routable_ipv4(Some("[::FFFF:192.168.1.20]")),
            Some("192.168.1.20".into())
        );
        assert_eq!(normalize_routable_ipv4(Some("127.0.0.1")), None);
        assert_eq!(normalize_routable_ipv4(Some("::ffff:127.0.0.1")), None);
        assert_eq!(normalize_routable_ipv4(Some("0.0.0.0")), None);
        assert_eq!(normalize_routable_ipv4(Some("fe80::1")), None);
        assert_eq!(normalize_routable_ipv4(Some("not-an-ip")), None);
        assert_eq!(normalize_routable_ipv4(Some("中文主机")), None);
        assert_eq!(normalize_routable_ipv4(Some("abcde🚀")), None);
        assert_eq!(normalize_routable_ipv4(None), None);
    }

    #[test]
    fn is_valid_host_and_hostname_match_rfc1123_rules() {
        for valid in [
            "192.168.0.10",
            "0.0.0.0",
            "255.255.255.255",
            "192.168.001.010",
            "localhost",
            "myhost",
            "myhost.local",
            "MacBook-Pro.local",
            "device-1.lan",
            "a.b.c.d",
            "300box.local",
            "001nas.local",
            "192.168.1.10.lan",
        ] {
            assert!(is_valid_host(valid), "expected valid host: {valid}");
        }

        let too_long_label = "a".repeat(64);
        let too_long_host = format!(
            "{}{}",
            format!("{}.", "a".repeat(63)).repeat(4),
            "a".repeat(60)
        );
        for invalid in [
            "",
            "999.1.2.3",
            "1.2.3",
            "123",
            "-bad",
            "bad-",
            "bad..name",
            ".leading",
            "trailing.",
            "host name",
            "host_name",
            "nas.local:13129",
            "http://nas.local",
            too_long_label.as_str(),
            too_long_host.as_str(),
        ] {
            assert!(!is_valid_host(invalid), "expected invalid host: {invalid}");
        }

        assert!(is_valid_hostname("localhost"));
        assert!(is_valid_hostname("myhost.local"));
        assert!(!is_valid_hostname("192.168.0.1"));
        assert!(!is_valid_hostname("999.1.2.3"));
    }

    #[test]
    fn normalize_host_strips_leading_zeros_from_ipv4_and_preserves_hostnames() {
        assert_eq!(normalize_host("192.168.001.010"), "192.168.1.10");
        assert_eq!(normalize_host("000.000.000.000"), "0.0.0.0");
        assert_eq!(normalize_host("192.168.0.10"), "192.168.0.10");
        assert_eq!(normalize_host("001nas.local"), "001nas.local");
        assert_eq!(normalize_host("300box.local"), "300box.local");
    }

    #[tokio::test]
    async fn resolve_hostname_to_ipv4s_coalesces_in_flight_lookups_and_unwinds_on_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let in_flight = Arc::new(Mutex::new(HashMap::new()));
        let sem = Arc::new(Semaphore::new(4));
        let invocations = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let mut tasks = Vec::new();
        for _ in 0..10 {
            let in_flight = in_flight.clone();
            let sem = sem.clone();
            let invocations = invocations.clone();
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            tasks.push(tokio::spawn(async move {
                tokio::time::timeout(
                    Duration::from_millis(40),
                    resolve_hostname_to_ipv4s_with(
                        "coalesce-test.local",
                        &in_flight,
                        &sem,
                        move |_| {
                            invocations.fetch_add(1, Ordering::SeqCst);
                            let _ = started_tx.send(());
                            let _ = release_rx
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(5));
                            vec!["10.20.0.20".into(), "192.168.1.20".into()]
                        },
                    ),
                )
                .await
            }));
        }

        let results: Vec<_> = futures_util::future::join_all(tasks)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();
        assert!(started_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert!(results.iter().all(Result::is_err));
        assert_eq!(invocations.load(Ordering::SeqCst), 1);

        let _ = release_tx.send(());
        let after = resolve_hostname_to_ipv4s_with("coalesce-test.local", &in_flight, &sem, |_| {
            vec!["10.20.0.21".into()]
        })
        .await;
        assert!(
            after == vec!["10.20.0.20", "192.168.1.20"] || after == vec!["10.20.0.21"],
            "unexpected resolved list: {after:?}"
        );
    }
}
