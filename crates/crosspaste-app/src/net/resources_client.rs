//! Cross-platform HTTP/HTTPS resource fetcher for web previews and external metadata.
//!
//! Port of Kotlin `ResourcesClient`, `AbstractResourcesClient`, and `DesktopResourcesClient`:
//! - Uses `reqwest` with `rustls` (OS certificate verifier across macOS, Windows, and Linux) and
//!   optional manual HTTP/SOCKS proxy from [`ConfigManager`].
//! - Enforces hard response-body byte limits (`Content-Length` pre-check plus bounded chunk
//!   streaming) so remote pages cannot exhaust memory.
//! - Rejects non-HTTP(S) URLs and non-HTTP(S) redirect targets.
//! - Guards public web previews against SSRF into loopback, link-local, or private/LAN addresses
//!   on redirects and sub-resource (`og:image`) fetches via a custom `reqwest::dns::Resolve`
//!   resolver, while still allowing users who explicitly copy a local/LAN URL to preview it.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, DNT, HeaderMap, HeaderValue, USER_AGENT,
};
use tracing::warn;

use crate::config::ConfigManager;

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
const DEFAULT_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8";
const DEFAULT_ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 10;
const MAX_CACHED_PROXY_CLIENTS: usize = 8;

/// Kotlin `ResourceRequestLimits`: byte caps applied before decoding external responses.
pub mod limits {
    /// Small JSON, properties, and checksum documents.
    pub const METADATA: usize = 1024 * 1024;
    /// HTML parsed for a URL preview.
    pub const HTML: usize = 8 * 1024 * 1024;
    /// Encoded OpenGraph / favicon image bytes before decoding.
    pub const IMAGE: usize = 16 * 1024 * 1024;
}

/// Network boundary policy for an outbound resource request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceFetchPolicy {
    /// Allows fetching a local/LAN URL when explicitly requested as the initial URL, while
    /// blocking any redirect from a public initial URL to loopback, link-local, or private IPs.
    AllowPrivateInitial,
    /// Strictly requires public destination addresses on both the target and every redirect
    /// (used for `og:image` fetches discovered inside a public HTML document).
    PublicOnly,
}

/// Kotlin `UrlUtils.isHttpUrl`: accepts only absolute `http://` or `https://` URLs with a
/// non-empty host (rejecting `file://`, `data:`, `ftp:`, relative paths, and empty-authority URLs
/// like `https:///favicon.ico`).
pub fn is_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return false;
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    // Reject empty authority (`https:///path`, `http://`, `https://?q`, `https://#frag`) that
    // WHATWG URL parsing would otherwise normalize by turning the first path segment into a host.
    if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|host| !host.is_empty())
}

/// Returns `true` when `ip` is loopback, link-local, private (RFC 1918 / ULA), CGNAT,
/// unspecified, multicast, documentation, or reserved rather than globally routable.
pub fn is_non_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_non_public_v4(v4),
        IpAddr::V6(v6) => is_non_public_v6(v6),
    }
}

fn is_non_public_v4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    let is_cgnat = a == 100 && (b & 0b1100_0000) == 64; // 100.64.0.0/10
    let is_reserved = a == 0 || a >= 240; // 0.0.0.0/8, 240.0.0.0/4
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || is_cgnat
        || is_reserved
}

fn is_non_public_v6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_non_public_v4(mapped);
    }
    let seg0 = v6.segments()[0];
    let is_unique_local = (seg0 & 0xfe00) == 0xfc00; // fc00::/7
    let is_link_local = (seg0 & 0xffc0) == 0xfe80; // fe80::/10
    v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || is_unique_local || is_link_local
}

/// Returns `true` when a URL host string is `localhost`, `*.localhost`, or a literal non-public IP.
pub fn is_non_public_host_literal(host: &str) -> bool {
    let normalized = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    if normalized == "localhost" || normalized.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return is_non_public_ip(ip);
    }
    false
}

/// DNS resolver that rejects any host resolving to loopback, link-local, or private/non-public IPs.
/// Attached to `reqwest::ClientBuilder::dns_resolver` so redirects and DNS rebinding cannot bypass
/// the public-only boundary at connect time.
struct PublicOnlyDnsResolver;

impl Resolve for PublicOnlyDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            if is_non_public_host_literal(&host) {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked non-public host: {host}"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() || addrs.iter().any(|addr| is_non_public_ip(addr.ip())) {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked non-public resolved address for host: {host}"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Resolves `host:port` to determine whether an explicitly copied initial URL targets a local/LAN
/// address (`true`) or a public address (`false`). DNS failure returns `false` so the request stays
/// on the stricter public-only path.
async fn host_resolves_to_non_public(host: &str, port: u16) -> bool {
    if is_non_public_host_literal(host) {
        return true;
    }
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    match tokio::net::lookup_host((clean_host, port)).await {
        Ok(addrs) => {
            let mut saw_any = false;
            for addr in addrs {
                saw_any = true;
                if is_non_public_ip(addr.ip()) {
                    return true;
                }
            }
            !saw_any
        }
        Err(_) => false,
    }
}

/// Fetched HTTP resource body, optional `Content-Type` header, and whether the origin was public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceResponse {
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    /// `true` when the page was fetched over the public network boundary (so sub-resource image
    /// fetches discovered in its HTML must use [`ResourceFetchPolicy::PublicOnly`]).
    pub fetched_from_public: bool,
}

impl ResourceResponse {
    /// Returns `true` when `Content-Type` matches `text/html`, `application/xml`, or
    /// `application/xhtml+xml` (matching Kotlin `OpenGraphService`).
    pub fn is_html_or_xml(&self) -> bool {
        let Some(raw) = self.content_type.as_deref() else {
            return false;
        };
        let essence = raw.split(';').next().map(str::trim).unwrap_or_default();
        essence.eq_ignore_ascii_case("text/html")
            || essence.eq_ignore_ascii_case("application/xml")
            || essence.eq_ignore_ascii_case("application/xhtml+xml")
    }

    /// Decodes the response body honoring any `charset=...` parameter in `Content-Type`, falling
    /// back to UTF-8.
    pub fn decode_text(&self) -> String {
        if let Some(charset) = self.charset()
            && let Some(encoding) = encoding_rs::Encoding::for_label(charset.as_bytes())
        {
            let (decoded, _, _) = encoding.decode(&self.body);
            return decoded.into_owned();
        }
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn charset(&self) -> Option<&str> {
        let raw = self.content_type.as_deref()?;
        for param in raw.split(';').skip(1) {
            let (key, value) = param.split_once('=')?;
            if key.trim().eq_ignore_ascii_case("charset") {
                let cleaned = value.trim().trim_matches('"').trim_matches('\'');
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
        None
    }
}

/// Errors returned by [`ResourcesClient::request_with_policy`].
#[derive(Debug)]
pub enum ResourceError {
    InvalidUrl(String),
    BlockedPrivateAddress(String),
    TooLarge { max_bytes: usize },
    HttpStatus(u16),
    Transport(String),
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(url) => write!(f, "invalid resource URL: {url}"),
            Self::BlockedPrivateAddress(url) => {
                write!(f, "blocked non-public resource URL: {url}")
            }
            Self::TooLarge { max_bytes } => {
                write!(f, "resource response exceeds {max_bytes} bytes")
            }
            Self::HttpStatus(code) => write!(f, "HTTP error: {code}"),
            Self::Transport(msg) => write!(f, "resource request failed: {msg}"),
        }
    }
}

impl ResourceError {
    /// Returns a URL-free error category suitable for persistent diagnostic logs.
    pub fn log_kind(&self) -> &'static str {
        match self {
            Self::InvalidUrl(_) => "invalid_url",
            Self::BlockedPrivateAddress(_) => "blocked_private_address",
            Self::TooLarge { .. } => "too_large",
            Self::HttpStatus(_) => "http_status",
            Self::Transport(_) => "transport",
        }
    }

    /// Returns the HTTP status code when this error represents a non-success HTTP response.
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::HttpStatus(code) => Some(*code),
            _ => None,
        }
    }
}

impl std::error::Error for ResourceError {}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction over external HTTP fetches so [`crate::rendering::OpenGraphService`] can be tested
/// offline with deterministic fixtures.
pub trait ResourcesClient: Send + Sync {
    fn request_with_policy<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
        policy: ResourceFetchPolicy,
    ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>>;

    fn request<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
    ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>> {
        self.request_with_policy(url, max_bytes, ResourceFetchPolicy::AllowPrivateInitial)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
    block_private_redirects: bool,
}

/// Production cross-platform resource client backed by `reqwest` + `rustls`, honoring live manual
/// proxy settings from [`ConfigManager`].
pub struct DesktopResourcesClient {
    config_manager: Arc<ConfigManager>,
    direct_public_client: Result<reqwest::Client, String>,
    direct_any_client: Result<reqwest::Client, String>,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
}

impl DesktopResourcesClient {
    pub fn new(config_manager: Arc<ConfigManager>) -> Self {
        let direct_public_client = build_client_with_tls_fallback(None, true);
        let direct_any_client = build_client_with_tls_fallback(None, false);
        Self {
            config_manager,
            direct_public_client,
            direct_any_client,
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    fn direct_client(&self, public_only: bool) -> Result<reqwest::Client, ResourceError> {
        let client = if public_only {
            &self.direct_public_client
        } else {
            &self.direct_any_client
        };
        client.clone().map_err(ResourceError::Transport)
    }

    fn current_proxy_key(&self, block_private_redirects: bool) -> Option<ProxyKey> {
        let cfg = self.config_manager.current();
        if !cfg.proxy.use_manual {
            return None;
        }
        let host = cfg.proxy.host.trim();
        if host.is_empty() {
            return None;
        }
        let port: u16 = cfg.proxy.port.trim().parse().ok()?;
        if port == 0 {
            return None;
        }
        Some(ProxyKey {
            is_socks: cfg.proxy.proxy_type == crate::config::ProxyType::Socks,
            host: host.to_owned(),
            port,
            block_private_redirects,
        })
    }

    fn proxy_client(&self, key: ProxyKey) -> Option<reqwest::Client> {
        let mut cache = self
            .proxy_clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(client) = cache.get(&key) {
            return Some(client.clone());
        }
        match build_client_with_tls_fallback(Some(&key), key.block_private_redirects) {
            Ok(client) => {
                if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                    cache.clear();
                }
                cache.insert(key, client.clone());
                Some(client)
            }
            Err(error) => {
                warn!(%error, "Failed to build proxied resources client; falling back to direct");
                None
            }
        }
    }
}

fn build_client_with_tls_fallback(
    proxy: Option<&ProxyKey>,
    public_only: bool,
) -> Result<reqwest::Client, String> {
    build_client_with_fallback_using(
        || build_client(proxy, public_only, false),
        || build_client(proxy, public_only, true),
        proxy.is_some(),
        public_only,
    )
}

fn build_client_with_fallback_using<FPrimary, FFallback, E>(
    primary: FPrimary,
    fallback: FFallback,
    has_proxy: bool,
    public_only: bool,
) -> Result<reqwest::Client, String>
where
    FPrimary: FnOnce() -> Result<reqwest::Client, E>,
    FFallback: FnOnce() -> Result<reqwest::Client, E>,
    E: std::fmt::Display,
{
    match primary() {
        Ok(client) => Ok(client),
        Err(tls_error) => {
            warn!(
                error = %tls_error,
                has_proxy,
                public_only,
                "Failed to build resources client with system CA certificates; falling back to HTTP-only client"
            );
            fallback().map_err(|fallback_error| {
                format!("TLS client error: {tls_error}; HTTP-only fallback error: {fallback_error}")
            })
        }
    }
}

fn build_client(
    proxy: Option<&ProxyKey>,
    public_only: bool,
    http_only_fallback: bool,
) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(DEFAULT_USER_AGENT));
    headers.insert(ACCEPT, HeaderValue::from_static(DEFAULT_ACCEPT));
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(DEFAULT_ACCEPT_LANGUAGE),
    );
    headers.insert(DNT, HeaderValue::from_static("1"));

    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let target = attempt.url();
        if !is_http_url(target.as_str()) {
            return attempt.error("redirect to non-HTTP(S) URL blocked");
        }
        if public_only && target.host_str().is_none_or(is_non_public_host_literal) {
            return attempt.error("redirect to non-public host blocked");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(REQUEST_TIMEOUT)
        .redirect(redirect);

    if http_only_fallback {
        // Bypass OS CA root store loading when the host has no system CA certificates installed
        // (e.g., minimal Linux containers). An empty root store keeps TLS verification strict
        // (HTTPS fails with a certificate error rather than accepting untrusted certs) while
        // allowing plain HTTP requests and preventing startup panics.
        builder = builder.tls_certs_only([]);
    }

    if let Some(proxy) = proxy {
        let scheme = if proxy.is_socks { "socks5h" } else { "http" };
        let host = if proxy.host.contains(':') && !proxy.host.starts_with('[') {
            format!("[{}]", proxy.host)
        } else {
            proxy.host.clone()
        };
        let proxy_url = format!("{scheme}://{host}:{}", proxy.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    } else {
        builder = builder.no_proxy();
        if public_only {
            builder = builder.dns_resolver(Arc::new(PublicOnlyDnsResolver));
        }
    }

    builder.build()
}

impl ResourcesClient for DesktopResourcesClient {
    fn request_with_policy<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
        policy: ResourceFetchPolicy,
    ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>> {
        Box::pin(async move {
            if !is_http_url(url) {
                return Err(ResourceError::InvalidUrl(url.to_owned()));
            }
            let parsed =
                url::Url::parse(url).map_err(|_| ResourceError::InvalidUrl(url.to_owned()))?;
            let host = parsed
                .host_str()
                .ok_or_else(|| ResourceError::InvalidUrl(url.to_owned()))?;
            let port = parsed.port_or_known_default().unwrap_or(80);

            let (client, fetched_from_public) = if let Some(proxy_key) = self.current_proxy_key(
                policy == ResourceFetchPolicy::PublicOnly || !is_non_public_host_literal(host),
            ) {
                if policy == ResourceFetchPolicy::PublicOnly && is_non_public_host_literal(host) {
                    return Err(ResourceError::BlockedPrivateAddress(url.to_owned()));
                }
                let is_public = !is_non_public_host_literal(host);
                match self.proxy_client(proxy_key) {
                    Some(client) => (client, is_public),
                    None => {
                        if policy == ResourceFetchPolicy::PublicOnly {
                            (self.direct_client(true)?, true)
                        } else if host_resolves_to_non_public(host, port).await {
                            (self.direct_client(false)?, false)
                        } else {
                            (self.direct_client(true)?, true)
                        }
                    }
                }
            } else if policy == ResourceFetchPolicy::PublicOnly {
                if is_non_public_host_literal(host) {
                    return Err(ResourceError::BlockedPrivateAddress(url.to_owned()));
                }
                (self.direct_client(true)?, true)
            } else if host_resolves_to_non_public(host, port).await {
                (self.direct_client(false)?, false)
            } else {
                (self.direct_client(true)?, true)
            };

            let mut response = client.get(url).send().await.map_err(|e| {
                let msg = e.to_string();
                if msg.contains("blocked non-public") {
                    ResourceError::BlockedPrivateAddress(url.to_owned())
                } else {
                    ResourceError::Transport(msg)
                }
            })?;

            let status = response.status();
            if !status.is_success() {
                return Err(ResourceError::HttpStatus(status.as_u16()));
            }

            if let Some(content_length) = response.content_length()
                && content_length > max_bytes as u64
            {
                return Err(ResourceError::TooLarge { max_bytes });
            }

            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);

            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| ResourceError::Transport(e.to_string()))?
            {
                if body.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(ResourceError::TooLarge { max_bytes });
                }
                body.extend_from_slice(&chunk);
            }

            Ok(ResourceResponse {
                body,
                content_type,
                fetched_from_public,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn is_http_url_matches_kotlin_web_url_rules() {
        for valid in [
            "http://example.com/page",
            "https://example.com/page",
            "HTTPS://example.com/page",
            "https://example.com:8443/path?a=1#frag",
            "http://[::1]:8080/test",
        ] {
            assert!(is_http_url(valid), "expected valid HTTP URL: {valid}");
        }

        for invalid in [
            "file:/tmp/example.txt",
            "file:///tmp/example.txt",
            "file://server/shared/example.txt",
            "ftp://files.example.com/readme.txt",
            "mailto:user@example.com",
            "data:text/plain,hello",
            "https:///favicon.ico",
            "http://",
            "https://example.com:invalid/page",
            "//example.com/page",
            "/relative/path",
            " https://example.com",
            "",
        ] {
            assert!(
                !is_http_url(invalid),
                "expected invalid HTTP URL: {invalid}"
            );
        }
    }

    #[test]
    fn non_public_ip_and_host_classification() {
        for blocked in [
            "localhost",
            "sub.localhost",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.1",
            "192.168.1.20",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "[::1]",
            "[fc00::1]",
            "[fe80::1]",
            "[::ffff:127.0.0.1]",
            "[::ffff:192.168.1.1]",
        ] {
            assert!(
                is_non_public_host_literal(blocked),
                "expected non-public host: {blocked}"
            );
        }

        for public in [
            "example.com",
            "93.184.216.34",
            "1.1.1.1",
            "[2606:4700:4700::1111]",
        ] {
            assert!(
                !is_non_public_host_literal(public),
                "expected public host: {public}"
            );
        }
    }

    #[test]
    fn resource_response_content_type_and_charset_decoding() {
        let html = ResourceResponse {
            body: b"hello".to_vec(),
            content_type: Some("text/html; charset=utf-8".into()),
            fetched_from_public: true,
        };
        assert!(html.is_html_or_xml());
        assert_eq!(html.decode_text(), "hello");

        let xml = ResourceResponse {
            body: b"<doc/>".to_vec(),
            content_type: Some("application/xml".into()),
            fetched_from_public: true,
        };
        assert!(xml.is_html_or_xml());

        let image = ResourceResponse {
            body: vec![1, 2, 3],
            content_type: Some("image/png".into()),
            fetched_from_public: true,
        };
        assert!(!image.is_html_or_xml());

        // GBK encoded "中文"
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode("中文");
        let gbk = ResourceResponse {
            body: gbk_bytes.into_owned(),
            content_type: Some("text/html; charset=gbk".into()),
            fetched_from_public: true,
        };
        assert_eq!(gbk.decode_text(), "中文");
    }

    #[tokio::test]
    async fn public_only_policy_blocks_loopback_while_explicit_local_initial_is_allowed() {
        use axum::Router;
        use axum::routing::get;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/", get(|| async { "ok" }));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let client = DesktopResourcesClient::new(cfg);
        let url = format!("http://{addr}/");

        let blocked = client
            .request_with_policy(&url, limits::IMAGE, ResourceFetchPolicy::PublicOnly)
            .await;
        assert!(matches!(
            blocked,
            Err(ResourceError::BlockedPrivateAddress(_))
        ));

        let allowed = client
            .request_with_policy(&url, limits::HTML, ResourceFetchPolicy::AllowPrivateInitial)
            .await
            .unwrap();
        assert_eq!(allowed.body, b"ok");
        assert!(!allowed.fetched_from_public);

        server.abort();
    }

    #[tokio::test]
    async fn tls_fallback_builds_http_only_client_and_unavailable_client_returns_transport_error() {
        use axum::Router;
        use axum::routing::get;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/", get(|| async { "http-fallback-ok" }));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));

        let fallback_public = build_client_with_fallback_using(
            || {
                Err::<reqwest::Client, _>(
                    "No CA certificates were loaded from the system".to_owned(),
                )
            },
            || build_client(None, true, true).map_err(|e| e.to_string()),
            false,
            true,
        );
        let fallback_any = build_client_with_fallback_using(
            || {
                Err::<reqwest::Client, _>(
                    "No CA certificates were loaded from the system".to_owned(),
                )
            },
            || build_client(None, false, true).map_err(|e| e.to_string()),
            false,
            false,
        );
        let degraded_client = DesktopResourcesClient {
            config_manager: cfg.clone(),
            direct_public_client: fallback_public,
            direct_any_client: fallback_any,
            proxy_clients: Mutex::new(HashMap::new()),
        };

        let url = format!("http://{addr}/");
        let resp = degraded_client
            .request_with_policy(&url, limits::HTML, ResourceFetchPolicy::AllowPrivateInitial)
            .await
            .expect("HTTP-only fallback client should serve plain HTTP requests");
        assert_eq!(resp.body, b"http-fallback-ok");

        let blocked = degraded_client
            .request_with_policy(&url, limits::IMAGE, ResourceFetchPolicy::PublicOnly)
            .await;
        assert!(matches!(
            blocked,
            Err(ResourceError::BlockedPrivateAddress(_))
        ));

        let both_failed = build_client_with_fallback_using(
            || Err::<reqwest::Client, _>("No CA certificates were loaded from the system"),
            || Err::<reqwest::Client, _>("fallback failed"),
            false,
            true,
        );
        assert!(both_failed.is_err());

        let unavailable_client = DesktopResourcesClient {
            config_manager: cfg,
            direct_public_client: Err("simulated init failure".into()),
            direct_any_client: Err("simulated init failure".into()),
            proxy_clients: Mutex::new(HashMap::new()),
        };
        let err = unavailable_client
            .request_with_policy(&url, limits::HTML, ResourceFetchPolicy::AllowPrivateInitial)
            .await
            .expect_err("unavailable client should surface Transport error without panicking");
        assert!(
            matches!(err, ResourceError::Transport(msg) if msg.contains("simulated init failure"))
        );

        server.abort();
    }

    #[test]
    fn build_client_manual_proxy_compatibility_matches_reqwest_url_parser() {
        for (host, is_socks) in [
            ("127.0.0.1", false),
            ("::1", true),
            ("proxy.example.com.", false),
            ("bücher.example", false),
            ("bücher.example.", true),
        ] {
            let key = ProxyKey {
                is_socks,
                host: host.to_owned(),
                port: 7890,
                block_private_redirects: true,
            };
            assert!(
                build_client(Some(&key), true, true).is_ok(),
                "expected reqwest proxy client to accept '{host}' (is_socks={is_socks})"
            );
        }

        // Document transport boundary: reqwest 0.13 rejects IPv6 zone/scope IDs (`%...`),
        // which is why Linux proxy settings must reject scoped IPv6 addresses before persisting.
        for is_socks in [false, true] {
            let scoped = ProxyKey {
                is_socks,
                host: "fe80::1%12".to_owned(),
                port: 7890,
                block_private_redirects: true,
            };
            assert!(
                build_client(Some(&scoped), true, true).is_err(),
                "expected reqwest proxy client to reject scoped IPv6 (is_socks={is_socks})"
            );
        }
    }
}
