//! HTTPS client for `crosspaste-cloud` account endpoints, honoring manual HTTP/SOCKS proxy
//! settings from [`ConfigManager`].

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{
    AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracing::warn;

use crate::account::types::{
    AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudFailure, CloudResult,
    ContentKeyResponse, DeviceTokenRequest, EmailCodeStartRequest, EmailCodeStartResponse,
    EmailCodeVerifyRequest, PluginAssertionRequest, PluginAssertionResponse,
};
use crate::config::{ConfigManager, ProxyType};

pub const CLOUD_API_BASE_URL: &str = "https://api.crosspastecloud.com";
pub const CLOUD_API_BASE_URL_ENV: &str = "CROSSPASTE_CLOUD_API_BASE_URL";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CACHED_PROXY_CLIENTS: usize = 8;

const TERMINAL_DEVICE_CODES: &[&str] = &["device_revoked", "device_unknown"];
const CLOCK_SKEW_CODE: &str = "clock_skew";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Transport interface for `crosspaste-cloud` account routes.
pub trait CloudAccountClient: Send + Sync {
    fn base_url(&self) -> &str {
        CLOUD_API_BASE_URL
    }

    fn start_email_code<'a>(
        &'a self,
        request: &'a EmailCodeStartRequest,
    ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>>;

    fn verify_email_code<'a>(
        &'a self,
        request: &'a EmailCodeVerifyRequest,
    ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>>;

    /// The only route that maps terminal error codes to [`CloudResult::SignedOut`] or
    /// [`CloudResult::ClockSkew`].
    fn device_token<'a>(
        &'a self,
        request: &'a DeviceTokenRequest,
    ) -> BoxFuture<'a, CloudResult<AccessToken>>;

    fn get_account<'a>(&'a self, access_token: &'a str)
    -> BoxFuture<'a, CloudResult<CloudAccount>>;

    fn get_content_key<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>>;

    fn issue_plugin_assertion<'a>(
        &'a self,
        access_token: &'a str,
        request: &'a PluginAssertionRequest,
    ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>>;

    fn delete_account<'a>(&'a self, access_token: &'a str) -> BoxFuture<'a, CloudResult<()>>;

    fn get_devices<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudDeviceList>>;

    fn remove_device<'a>(
        &'a self,
        access_token: &'a str,
        device_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<()>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
}

/// Production [`CloudAccountClient`] backed by `reqwest` + `rustls`.
pub struct HttpCloudAccountClient {
    config_manager: Arc<ConfigManager>,
    base_url: String,
    direct_client: Result<reqwest::Client, String>,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
}

impl HttpCloudAccountClient {
    pub fn new(config_manager: Arc<ConfigManager>) -> Self {
        Self::with_base_url(config_manager, resolve_base_url())
    }

    pub fn with_base_url(config_manager: Arc<ConfigManager>, base_url: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_owned();
        let direct_client = build_client(None).map_err(|e| e.to_string());
        Self {
            config_manager,
            base_url,
            direct_client,
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn current_proxy_key(&self) -> Option<ProxyKey> {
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
            is_socks: cfg.proxy.proxy_type == ProxyType::Socks,
            host: host.to_owned(),
            port,
        })
    }

    fn client(&self) -> Result<reqwest::Client, CloudFailure> {
        if let Some(key) = self.current_proxy_key() {
            let mut cache = self
                .proxy_clients
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }
            match build_client(Some(&key)) {
                Ok(built) => {
                    if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                        cache.clear();
                    }
                    cache.insert(key, built.clone());
                    return Ok(built);
                }
                Err(error) => {
                    warn!(%error, "Failed to build proxied cloud account client; falling back to direct");
                }
            }
        }
        self.direct_client.clone().map_err(CloudFailure::network)
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        route: &'static str,
        is_device_token: bool,
        builder: reqwest::RequestBuilder,
    ) -> CloudResult<T> {
        self.send_inner(route, is_device_token, builder, |body| {
            serde_json::from_str::<T>(body).map_err(|e| e.to_string())
        })
        .await
    }

    async fn send_empty(
        &self,
        route: &'static str,
        builder: reqwest::RequestBuilder,
    ) -> CloudResult<()> {
        self.send_inner(route, false, builder, |_| Ok(())).await
    }

    async fn send_inner<T, F>(
        &self,
        route: &'static str,
        is_device_token: bool,
        builder: reqwest::RequestBuilder,
        parse: F,
    ) -> CloudResult<T>
    where
        F: FnOnce(&str) -> Result<T, String>,
    {
        let response = match builder.send().await {
            Ok(resp) => resp,
            Err(err) => {
                warn!(route, error = %err, "Cloud API request failed with no response");
                return CloudResult::Failed(CloudFailure::network(err.to_string()));
            }
        };
        let status = response.status().as_u16();
        let retry_after_seconds = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&secs| secs > 0);

        let body = match response.text().await {
            Ok(text) => text,
            Err(err) => {
                return CloudResult::Failed(CloudFailure {
                    status: Some(status),
                    code: None,
                    message: Some(err.to_string()),
                    retry_after_seconds,
                    ..CloudFailure::default()
                });
            }
        };

        if (200..300).contains(&status) {
            match parse(&body) {
                Ok(value) => CloudResult::Ok(value),
                Err(err) => CloudResult::Failed(CloudFailure {
                    status: Some(status),
                    code: Some("bad_response".to_owned()),
                    message: Some(err),
                    retry_after_seconds: None,
                    ..CloudFailure::default()
                }),
            }
        } else {
            parse_rejection(route, status, &body, is_device_token, retry_after_seconds)
        }
    }
}

impl CloudAccountClient for HttpCloudAccountClient {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn start_email_code<'a>(
        &'a self,
        request: &'a EmailCodeStartRequest,
    ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/auth/code/start", self.base_url);
            let builder = client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .json(request);
            self.send_json("code/start", false, builder).await
        })
    }

    fn verify_email_code<'a>(
        &'a self,
        request: &'a EmailCodeVerifyRequest,
    ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/auth/code/verify", self.base_url);
            let builder = client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .json(request);
            self.send_json("code/verify", false, builder).await
        })
    }

    fn device_token<'a>(
        &'a self,
        request: &'a DeviceTokenRequest,
    ) -> BoxFuture<'a, CloudResult<AccessToken>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/auth/device-token", self.base_url);
            let builder = client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .json(request);
            self.send_json("device-token", true, builder).await
        })
    }

    fn get_account<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudAccount>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/account", self.base_url);
            let builder = client
                .get(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"));
            self.send_json("GET account", false, builder).await
        })
    }

    fn get_content_key<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/account/content-key", self.base_url);
            let builder = client
                .get(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"));
            self.send_json("GET content-key", false, builder).await
        })
    }

    fn issue_plugin_assertion<'a>(
        &'a self,
        access_token: &'a str,
        request: &'a PluginAssertionRequest,
    ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/account/plugin-assertion", self.base_url);
            let builder = client
                .post(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .header(CONTENT_TYPE, "application/json")
                .json(request);
            self.send_json("POST plugin-assertion", false, builder)
                .await
        })
    }

    fn delete_account<'a>(&'a self, access_token: &'a str) -> BoxFuture<'a, CloudResult<()>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/account", self.base_url);
            let builder = client
                .delete(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"));
            self.send_empty("DELETE account", builder).await
        })
    }

    fn get_devices<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, CloudResult<CloudDeviceList>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let url = format!("{}/v1/devices", self.base_url);
            let builder = client
                .get(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"));
            self.send_json("GET devices", false, builder).await
        })
    }

    fn remove_device<'a>(
        &'a self,
        access_token: &'a str,
        device_id: &'a str,
    ) -> BoxFuture<'a, CloudResult<()>> {
        Box::pin(async move {
            let client = match self.client() {
                Ok(c) => c,
                Err(f) => return CloudResult::Failed(f),
            };
            let encoded_id: String =
                form_urlencoded::byte_serialize(device_id.as_bytes()).collect();
            let url = format!("{}/v1/devices/{encoded_id}", self.base_url);
            let builder = client
                .delete(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"));
            self.send_empty("DELETE device", builder).await
        })
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorBody {
    code: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    server_time: Option<i64>,
}

fn parse_rejection<T>(
    route: &'static str,
    status: u16,
    body: &str,
    is_device_token: bool,
    retry_after_seconds: Option<u32>,
) -> CloudResult<T> {
    let error = serde_json::from_str::<ErrorEnvelope>(body)
        .ok()
        .map(|env| env.error);
    let code = error.as_ref().map(|e| e.code.clone());
    warn!(route, status, code = ?code, "Cloud API returned error status");

    if is_device_token && let Some(ref err) = error {
        if TERMINAL_DEVICE_CODES.contains(&err.code.as_str()) {
            return CloudResult::SignedOut {
                code: err.code.clone(),
            };
        }
        if err.code == CLOCK_SKEW_CODE
            && let Some(server_time) = err.server_time
        {
            return CloudResult::ClockSkew { server_time };
        }
    }

    CloudResult::Failed(CloudFailure {
        status: Some(status),
        code,
        message: error.and_then(|e| e.message),
        retry_after_seconds,
        ..CloudFailure::default()
    })
}

pub(crate) fn resolve_base_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var(CLOUD_API_BASE_URL_ENV) {
        let trimmed = raw.trim();
        if (trimmed.starts_with("https://")
            || trimmed.starts_with("http://127.0.0.1")
            || trimmed.starts_with("http://localhost"))
            && url::Url::parse(trimmed).is_ok()
        {
            return trimmed.trim_end_matches('/').to_owned();
        }
    }
    CLOUD_API_BASE_URL.to_owned()
}

fn build_client(proxy: Option<&ProxyKey>) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    let user_agent = format!("CrossPaste-Desktop/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(value) = HeaderValue::from_str(&user_agent) {
        headers.insert(USER_AGENT, value);
    }

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        // Never follow redirects automatically so Bearer tokens cannot leak across origins.
        .redirect(reqwest::redirect::Policy::none());

    if let Some(proxy) = proxy {
        let scheme = if proxy.is_socks { "socks5h" } else { "http" };
        let host = if proxy.host.contains(':') && !proxy.host.starts_with('[') {
            format!("[{}]", proxy.host)
        } else {
            proxy.host.clone()
        };
        let proxy_url = format!("{scheme}://{host}:{}", proxy.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    }

    builder.build()
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{delete, get, post};
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;
    use crate::account::types::{CloudPlan, DeviceRegistration};
    use crate::config::AppConfig;

    async fn spawn_mock_cloud(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (format!("http://{addr}"), handle)
    }

    fn make_client(base_url: String) -> HttpCloudAccountClient {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        HttpCloudAccountClient::with_base_url(cfg, base_url)
    }

    #[tokio::test]
    async fn start_and_verify_code_and_retry_after_parsing() {
        let app = Router::new()
            .route(
                "/v1/auth/code/start",
                post(|Json(body): Json<serde_json::Value>| async move {
                    if body["email"] == "rate@example.com" {
                        let mut headers = HeaderMap::new();
                        headers.insert("retry-after", "45".parse().unwrap());
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            headers,
                            Json(json!({ "error": { "code": "rate_limited", "message": "slow down" } })),
                        );
                    }
                    (
                        StatusCode::OK,
                        HeaderMap::new(),
                        Json(json!({
                            "challengeId": "chg-123",
                            "retryAfterSeconds": 60,
                            "expiresInSeconds": 600
                        })),
                    )
                }),
            )
            .route(
                "/v1/auth/code/verify",
                post(|| async {
                    Json(json!({
                        "accountId": "acc-1",
                        "deviceId": "dev-1",
                        "isNewAccount": true,
                        "token": {
                            "accessToken": "jwt-1",
                            "expiresIn": 3600,
                            "plan": "cloud_monthly",
                            "quota": { "storageBytes": 5368709120_i64, "maxItemBytes": 52428800_i64, "retentionDays": 30 }
                        }
                    }))
                }),
            );

        let (base_url, server) = spawn_mock_cloud(app).await;
        let client = make_client(base_url);

        let started = client
            .start_email_code(&EmailCodeStartRequest {
                email: "alice@example.com".into(),
            })
            .await;
        assert_eq!(
            started,
            CloudResult::Ok(EmailCodeStartResponse {
                challenge_id: "chg-123".into(),
                retry_after_seconds: 60,
                expires_in_seconds: 600,
            })
        );

        let limited = client
            .start_email_code(&EmailCodeStartRequest {
                email: "rate@example.com".into(),
            })
            .await;
        assert_eq!(
            limited,
            CloudResult::Failed(CloudFailure {
                status: Some(429),
                code: Some("rate_limited".into()),
                message: Some("slow down".into()),
                retry_after_seconds: Some(45),
                ..CloudFailure::default()
            })
        );

        let verified = client
            .verify_email_code(&EmailCodeVerifyRequest {
                challenge_id: "chg-123".into(),
                code: "001234".into(),
                device: DeviceRegistration {
                    app_instance_id: "inst-1".into(),
                    name: "MacBook".into(),
                    platform: "macos".into(),
                    sign_public_key: "abc".into(),
                    client_version: Some("3.0.0".into()),
                },
            })
            .await;
        match verified {
            CloudResult::Ok(session) => {
                assert_eq!(session.account_id, "acc-1");
                assert_eq!(session.device_id, "dev-1");
                assert!(session.is_new_account);
                assert_eq!(session.token.plan, CloudPlan::CloudMonthly);
            }
            other => panic!("unexpected verify result: {other:?}"),
        }

        server.abort();
    }

    #[tokio::test]
    async fn device_token_maps_terminal_codes_and_clock_skew_while_account_401_stays_failed() {
        let app = Router::new()
            .route(
                "/v1/auth/device-token",
                post(|Json(body): Json<serde_json::Value>| async move {
                    match body["deviceId"].as_str().unwrap_or_default() {
                        "revoked" => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "code": "device_revoked", "message": "revoked" } })),
                        ),
                        "skew" => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "code": "clock_skew", "message": "skew", "serverTime": 1760000123 } })),
                        ),
                        _ => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "code": "unauthorized", "message": "bad sig" } })),
                        ),
                    }
                }),
            )
            .route(
                "/v1/account",
                get(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "code": "device_revoked", "message": "revoked" } })),
                    )
                }),
            )
            .route("/v1/devices/{id}", delete(|| async { StatusCode::NO_CONTENT }));

        let (base_url, server) = spawn_mock_cloud(app).await;
        let client = make_client(base_url);

        assert_eq!(
            client
                .device_token(&DeviceTokenRequest {
                    device_id: "revoked".into(),
                    timestamp: 1,
                    nonce: "n".repeat(32),
                    signature: "sig".into(),
                })
                .await,
            CloudResult::SignedOut {
                code: "device_revoked".into()
            }
        );

        assert_eq!(
            client
                .device_token(&DeviceTokenRequest {
                    device_id: "skew".into(),
                    timestamp: 1,
                    nonce: "n".repeat(32),
                    signature: "sig".into(),
                })
                .await,
            CloudResult::ClockSkew {
                server_time: 1_760_000_123
            }
        );

        // Non-device-token route must NEVER return SignedOut even if body says device_revoked.
        assert!(matches!(
            client.get_account("jwt").await,
            CloudResult::Failed(CloudFailure {
                status: Some(401),
                ..
            })
        ));

        assert_eq!(
            client.remove_device("jwt", "dev-1").await,
            CloudResult::Ok(())
        );

        server.abort();
    }

    #[tokio::test]
    async fn parses_account_entitlements_and_mints_plugin_assertion() {
        let app = Router::new()
            .route(
                "/v1/account",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth == "Bearer jwt-legacy" {
                        return Json(json!({
                            "accountId": "acc-legacy",
                            "identities": [{ "provider": "email", "subject": "legacy@example.com" }],
                            "plan": "none",
                            "entitlementEndsAt": null,
                            "quota": { "storageBytes": 0, "maxItemBytes": 0, "retentionDays": 0 },
                            "usedBytes": 0,
                            "createdAt": 1750000000,
                            "canDeleteAccount": true
                        }));
                    }
                    Json(json!({
                        "accountId": "acc-1",
                        "identities": [{ "provider": "email", "subject": "alice@example.com" }],
                        "plan": "cloud_yearly",
                        "entitlementEndsAt": 1800000000,
                        "entitlements": ["com.crosspaste.mouse.v1"],
                        "quota": { "storageBytes": 5368709120_i64, "maxItemBytes": 52428800_i64, "retentionDays": 30 },
                        "usedBytes": 42,
                        "createdAt": 1750000000,
                        "canDeleteAccount": true
                    }))
                }),
            )
            .route(
                "/v1/account/plugin-assertion",
                post(|headers: HeaderMap, Json(body): Json<serde_json::Value>| async move {
                    let auth = headers
                        .get(AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth != "Bearer primary-access-jwt" {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "code": "device_revoked", "message": "revoked" } })),
                        );
                    }
                    match body["pluginId"].as_str().unwrap_or_default() {
                        "com.crosspaste.mouse" => (
                            StatusCode::OK,
                            Json(json!({
                                "pluginId": "com.crosspaste.mouse",
                                "email": "alice@example.com",
                                "accountAssertion": "scoped-plugin-jwt",
                                "expiresIn": 300,
                                "expiresAt": 1800000300,
                                "scope": "license:read license:activate"
                            })),
                        ),
                        "com.example.no-email" => (
                            StatusCode::CONFLICT,
                            Json(json!({ "error": { "code": "conflict", "message": "account has no verified email address" } })),
                        ),
                        _ => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": { "code": "invalid_request", "message": "unsupported pluginId" } })),
                        ),
                    }
                }),
            );

        let (base_url, server) = spawn_mock_cloud(app).await;
        let client = make_client(base_url);

        let account = match client.get_account("primary-access-jwt").await {
            CloudResult::Ok(acc) => acc,
            other => panic!("expected Ok account, got {other:?}"),
        };
        assert_eq!(account.entitlements, vec!["com.crosspaste.mouse.v1"]);

        // Backwards compatibility when server omits `entitlements`.
        let legacy = match client.get_account("jwt-legacy").await {
            CloudResult::Ok(acc) => acc,
            other => panic!("expected Ok legacy account, got {other:?}"),
        };
        assert!(legacy.entitlements.is_empty());

        let assertion = match client
            .issue_plugin_assertion(
                "primary-access-jwt",
                &PluginAssertionRequest {
                    plugin_id: "com.crosspaste.mouse".into(),
                },
            )
            .await
        {
            CloudResult::Ok(resp) => resp,
            other => panic!("expected Ok assertion, got {other:?}"),
        };
        assert_eq!(assertion.plugin_id, "com.crosspaste.mouse");
        assert_eq!(assertion.email, "alice@example.com");
        assert_eq!(assertion.account_assertion, "scoped-plugin-jwt");
        assert_eq!(assertion.expires_in, 300);
        assert_eq!(assertion.expires_at, 1_800_000_300);
        assert_eq!(assertion.scope, "license:read license:activate");

        // 409 conflict & 400 bad request map to Failed (never SignedOut).
        let conflict = client
            .issue_plugin_assertion(
                "primary-access-jwt",
                &PluginAssertionRequest {
                    plugin_id: "com.example.no-email".into(),
                },
            )
            .await;
        assert!(matches!(
            conflict,
            CloudResult::Failed(ref f) if f.is_conflict()
        ));

        let bad_plugin = client
            .issue_plugin_assertion(
                "primary-access-jwt",
                &PluginAssertionRequest {
                    plugin_id: "com.example.unknown".into(),
                },
            )
            .await;
        assert!(matches!(
            bad_plugin,
            CloudResult::Failed(ref f) if f.is_invalid_request()
        ));

        // 401 on plugin-assertion stays Failed so CloudSession triggers a single device-token retry.
        let unauth = client
            .issue_plugin_assertion(
                "expired-jwt",
                &PluginAssertionRequest {
                    plugin_id: "com.crosspaste.mouse".into(),
                },
            )
            .await;
        assert!(matches!(
            unauth,
            CloudResult::Failed(ref f) if f.status == Some(401)
        ));

        server.abort();
    }

    #[tokio::test]
    async fn fetches_content_key_and_maps_errors_without_signing_out() {
        let app = Router::new().route(
            "/v1/account/content-key",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if auth == "Bearer valid-jwt" {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "keyId": "ck_01",
                            "algorithm": "AES-256-GCM",
                            "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
                            "createdAt": 1766716800
                        })),
                    );
                }
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": { "code": "device_revoked", "message": "revoked" } })),
                )
            }),
        );

        let (base_url, server) = spawn_mock_cloud(app).await;
        let client = make_client(base_url);

        let resp = match client.get_content_key("valid-jwt").await {
            CloudResult::Ok(ck) => ck,
            other => panic!("expected Ok content key, got {other:?}"),
        };
        assert_eq!(resp.key_id, "ck_01");
        assert_eq!(resp.algorithm, "AES-256-GCM");
        assert_eq!(resp.key, "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=");
        assert_eq!(resp.created_at, 1_766_716_800);

        // Non-device-token route stays Failed on 401 so CloudSession performs a single refresh.
        assert!(matches!(
            client.get_content_key("expired-jwt").await,
            CloudResult::Failed(CloudFailure {
                status: Some(401),
                ..
            })
        ));

        server.abort();
    }
}
