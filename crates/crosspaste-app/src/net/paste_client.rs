//! Port of Kotlin `PasteClient` with its `ClientEncryptPlugin` and `ClientDecryptPlugin`: the
//! shared HTTP client every client API sends through.
//!
//! A request for a [`Target`] with `secure` set has its body encrypted for that peer, and
//! a successful response decrypted: a JSON one whole, an `application/octet-stream` one record
//! by record. Pairing v3 requests have no target and are never encrypted.
//!
//! An encrypted request body is always sent as `application/json`, as Kotlin's encrypt plugin
//! does even for `postBinary`: a route cannot tell binary from JSON by the request type. A
//! binary response, on the other hand, must be `application/octet-stream`, or neither side
//! decrypts it as records.
//!
//! Bodies are read whole before they are returned, as Kotlin's decrypt plugin and every Kotlin
//! caller do; the largest is a 16 MiB file chunk.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX};
use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH,
};
use crosspaste_crypto::SecureMessageProcessor;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{RequestBuilder, StatusCode};
use serde::Serialize;

use crate::net::client_api::{ClientApiError, ClientApiResult, classify};
use crate::net::plugin::encrypted_http_body::{
    ChunkedResponseDecoder, EncryptedBodyError, MAX_JSON_RESPONSE_CIPHERTEXT_SIZE,
    decrypt_json_response, too_large,
};
use crate::net::response::has_content_type;
use crate::net::sync_api::ENDPOINT_PROOF_PREFIX;
use crate::secure::SecureStore;

/// Push responses contain session metadata, an error, or up to 16,384 missing indexes.
/// Even the longest valid index list fits within this bound.
const MAX_PUSH_RESPONSE_BYTES: usize = 128 * 1024;

/// Kotlin `HEADER_APP_INSTANCE_ID`: identifies the caller on every request.
pub const HEADER_APP_INSTANCE_ID: &str = "appInstanceId";
/// The peer a request is meant for.
pub const HEADER_TARGET_APP_INSTANCE_ID: &str = "targetAppInstanceId";
/// Present (as `1`) when the request and response bodies are encrypted.
pub const HEADER_SECURE: &str = "secure";

/// Kotlin `HttpTimeout.requestTimeoutMillis` and the `post`/`get` default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(3000);

/// The peer a sync request is for: Kotlin's `targetAppInstanceId` header, plus `secure: 1`
/// when encrypted sync is enabled.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub app_instance_id: &'a str,
    pub secure: bool,
}

/// A response whose body has been read, and decrypted when it was encrypted.
#[derive(Debug)]
pub struct PasteResponse {
    pub url: String,
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub remote_addr: Option<SocketAddr>,
}

pub struct PasteClient {
    app_instance_id: String,
    secure_store: Arc<SecureStore>,
    client: reqwest::Client,
}

impl PasteClient {
    pub fn new(app_instance_id: String, secure_store: Arc<SecureStore>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        let default_redirects = reqwest::redirect::Policy::default();
        let client = reqwest::Client::builder()
            .no_proxy()
            // LAN sync only speaks plain HTTP (with application-layer encryption), so bypass
            // OS CA root loading to avoid startup panics on minimal Linux hosts without
            // `ca-certificates`.
            .tls_certs_only([])
            .default_headers(headers)
            .timeout(DEFAULT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                // Keep file transfers and discovery proofs on the selected endpoint.
                if attempt.previous().first().is_some_and(|url| {
                    matches!(
                        url.path(),
                        PUSH_PREPARE_PATH | FILE_PUSH_PATH | PUSH_COMPLETE_PATH | FILE_PULL_PATH
                    ) || url.path().starts_with(ICON_PULL_PREFIX)
                        || url.path().starts_with(ICON_PUSH_PREFIX)
                        || url.path().starts_with(ENDPOINT_PROOF_PREFIX)
                }) {
                    attempt.stop()
                } else {
                    default_redirects.redirect(attempt)
                }
            }))
            .build()
            .expect("an HTTP client without TLS always builds");
        Self {
            app_instance_id,
            secure_store,
            client,
        }
    }

    pub(crate) fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    /// Posts `message` as JSON to `url`.
    pub async fn post<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.post_json(message, target, url, timeout, HeaderMap::new(), None)
            .await
    }

    pub async fn post_push_json<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Target<'_>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        self.post_json(
            message,
            Some(target),
            url,
            timeout,
            headers,
            Some(MAX_PUSH_RESPONSE_BYTES),
        )
        .await
    }

    pub(crate) async fn post_json<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
        response_limit: Option<usize>,
    ) -> ClientApiResult<PasteResponse> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            ClientApiError::UnknownError
        })?;
        let request = self.client.post(url).headers(headers).timeout(timeout);
        self.send(
            request,
            Some((json, "application/json")),
            target,
            response_limit,
        )
        .await
    }

    /// Kotlin `postBinary`. Secure requests still use JSON as their content type.
    pub async fn post_binary(
        &self,
        bytes: Vec<u8>,
        content_type: &'static str,
        target: Target<'_>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        let request = self.client.post(url).headers(headers).timeout(timeout);
        self.send(
            request,
            Some((bytes, content_type)),
            Some(target),
            Some(MAX_PUSH_RESPONSE_BYTES),
        )
        .await
    }

    pub async fn get(
        &self,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.get_with_headers(target, HeaderMap::new(), url, timeout)
            .await
    }

    /// A GET with extra request headers (Kotlin's `headersBuilder`).
    pub async fn get_with_headers(
        &self,
        target: Option<Target<'_>>,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let request = self.client.get(url).headers(headers).timeout(timeout);
        self.send(request, None, target, None).await
    }

    pub(crate) async fn get_bounded(
        &self,
        target: Target<'_>,
        url: reqwest::Url,
        timeout: Duration,
        response_limit: usize,
    ) -> ClientApiResult<PasteResponse> {
        let request = self.client.get(url).timeout(timeout);
        self.send(request, None, Some(target), Some(response_limit))
            .await
    }

    async fn send(
        &self,
        mut request: RequestBuilder,
        body: Option<(Vec<u8>, &'static str)>,
        target: Option<Target<'_>>,
        response_limit: Option<usize>,
    ) -> ClientApiResult<PasteResponse> {
        request = request.header(HEADER_APP_INSTANCE_ID, &self.app_instance_id);
        let mut processor = None;
        if let Some(target) = target {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target.app_instance_id);
            if target.secure {
                request = request.header(HEADER_SECURE, "1");
                processor = Some(self.message_processor(target.app_instance_id)?);
            }
        }
        if let Some((bytes, content_type)) = body {
            let (body, content_type) = match &processor {
                Some(processor) => (processor.encrypt(&bytes), "application/json"),
                None => (bytes, content_type),
            };
            request = request.header(CONTENT_TYPE, content_type).body(body);
        }
        let response = request.send().await.map_err(classify)?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let response_secure = status.is_success()
            && (processor.is_some()
                || headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) == Some(b"1"));
        let processor = if response_secure {
            match processor {
                Some(processor) => Some(processor),
                None => match target {
                    Some(target) => Some(self.message_processor(target.app_instance_id)?),
                    None => None,
                },
            }
        } else {
            None
        };
        let body = match (processor, response_limit) {
            (Some(processor), limit) => read_decrypted(response, &processor, limit).await?,
            (None, Some(limit)) => read_bounded(response, limit).await?,
            (None, None) => response.bytes().await.map_err(classify)?.to_vec(),
        };
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
            remote_addr,
        })
    }

    fn message_processor(
        &self,
        target_app_instance_id: &str,
    ) -> ClientApiResult<Arc<SecureMessageProcessor>> {
        self.secure_store
            .get_message_processor(target_app_instance_id)
            .map_err(|e| {
                tracing::error!("Encrypt fail for {target_app_instance_id}: {e}");
                ClientApiError::EncryptFail
            })
    }
}

/// Kotlin `ClientDecryptPlugin`: other content types are left as they are.
async fn read_decrypted(
    mut response: reqwest::Response,
    processor: &SecureMessageProcessor,
    response_limit: Option<usize>,
) -> ClientApiResult<Vec<u8>> {
    let decrypted = if has_content_type(response.headers(), "application/json") {
        let limit = response_limit.unwrap_or(MAX_JSON_RESPONSE_CIPHERTEXT_SIZE as usize);
        let encrypted = read_bounded(response, limit).await?;
        decrypt_json_response(processor, &encrypted)
    } else if has_content_type(response.headers(), "application/octet-stream") {
        let mut decoder = ChunkedResponseDecoder::new(processor);
        if let Some(limit) = response_limit {
            decoder
                .push(&read_bounded(response, limit).await?)
                .map_err(body_error)?;
            return decoder.finish().map_err(body_error);
        }
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            decoder.push(&chunk).map_err(body_error)?;
        }
        decoder.finish()
    } else if let Some(limit) = response_limit {
        return read_bounded(response, limit).await;
    } else {
        return Ok(response.bytes().await.map_err(classify)?.to_vec());
    };
    decrypted.map_err(body_error)
}

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> ClientApiResult<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(classify)? {
        if chunk.len() > limit - body.len() {
            return Err(body_error(too_large("HTTP response", limit as i64)));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Kotlin `safeApiCall`: a key mismatch is `DecryptFail`; an oversized or truncated body is an
/// `IOException`, so `UnknownError`.
fn body_error(error: EncryptedBodyError) -> ClientApiError {
    tracing::warn!("encrypted response refused: {error}");
    match error {
        EncryptedBodyError::Decrypt => ClientApiError::DecryptFail,
        EncryptedBodyError::Payload(_) => ClientApiError::UnknownError,
    }
}
