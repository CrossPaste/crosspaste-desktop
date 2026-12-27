//! Ports of Kotlin `ServerDecryptionPluginFactory` and `ServerEncryptPluginFactory`: one axum
//! middleware plus the [`ReceivedBody`] extractor.
//!
//! For a request carrying `appInstanceId` and `secure`, the middleware looks up the peer's
//! processor and bounds the body by the route's ciphertext limit. As in Ktor, the body is
//! decrypted only when the route reads it (Kotlin `call.receive`), so a route's own checks run
//! first: `/sync/heartbeat` must answer a heartbeat meant for another device with
//! `NOT_MATCH_APP_INSTANCE_ID`, never with a key error, or the peer would forget that other
//! device's key. A successful response is encrypted for the peer: an `application/octet-stream`
//! one as it streams, in length-prefixed records, anything else whole.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use crosspaste_core::dto::pull::FILE_PULL_PATH;
use crosspaste_core::dto::push::{FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_PREPARE_PATH};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::SecureMessageProcessor;
use futures_util::StreamExt;

use super::encrypted_http_body::{encrypt_records, request_ciphertext_limit, too_large};
use crate::net::response::{fail_response, fail_response_with, has_content_type};
use crate::net::tls::TransportContext;
use crate::protocol::{HEADER_APP_INSTANCE_ID, HEADER_SECURE};
use crate::secure::SecureStore;

pub async fn server_encryption(
    State(secure_store): State<Arc<SecureStore>>,
    request: Request,
    next: Next,
) -> Response {
    if request
        .extensions()
        .get::<TransportContext>()
        .is_some_and(TransportContext::is_tls)
    {
        return next.run(request).await;
    }
    let app_instance_id = match secure_peer(request.headers()) {
        None => return next.run(request).await,
        Some(Ok(app_instance_id)) => app_instance_id,
        Some(Err(())) => {
            tracing::error!("Encrypt fail: the appInstanceId header is not text");
            return fail_response(StandardErrorCode::ENCRYPT_FAIL);
        }
    };
    let processor = secure_store
        .get_message_processor(&app_instance_id)
        .inspect_err(|e| tracing::error!("Encrypt fail for {app_instance_id}: {e}"))
        .ok();
    let path = request.uri().path();
    let mut request = if matches!(path, PUSH_PREPARE_PATH | FILE_PUSH_PATH | FILE_PULL_PATH)
        || path.starts_with(ICON_PUSH_PREFIX)
    {
        // Paired data routes authorize the caller before receive_body reads or decrypts the
        // payload. That read applies the same ciphertext cap as limit_request.
        request
    } else {
        match limit_request(request).await {
            Ok(request) => request,
            Err(refusal) => return refusal.into_response(),
        }
    };
    request.extensions_mut().insert(SecurePeer {
        processor: processor.clone(),
    });
    let response = next.run(request).await;
    if !response.status().is_success() {
        return response;
    }
    // Kotlin's `EncryptResponse` throws `ENCRYPT_FAIL` here when the peer has no key.
    let Some(processor) = processor else {
        return fail_response(StandardErrorCode::ENCRYPT_FAIL);
    };
    encrypt_response(response, processor).await
}

/// The peer a request is encrypted for, when both headers are present (whatever `secure`
/// says). An `appInstanceId` that is not text is an error, so `secure` can never be dropped.
fn secure_peer(headers: &HeaderMap) -> Option<Result<String, ()>> {
    if !headers.contains_key(HEADER_SECURE) {
        return None;
    }
    let app_instance_id = headers.get(HEADER_APP_INSTANCE_ID)?;
    Some(app_instance_id.to_str().map(str::to_owned).map_err(drop))
}

/// What the middleware hands [`ReceivedBody`] for a secure request: `None` when the peer has
/// no usable key.
#[derive(Clone)]
struct SecurePeer {
    processor: Option<Arc<SecureMessageProcessor>>,
}

/// Kotlin `readLimitedByteArray` with `validateEncryptedContentLength`: the encrypted body,
/// buffered within the route's limit.
async fn limit_request(request: Request) -> Result<Request, Refusal> {
    let max_bytes = request_ciphertext_limit(request.uri().path());
    let (parts, body) = request.into_parts();
    let declared_length = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok());
    if declared_length.is_some_and(|length| length > max_bytes) {
        return Err(Refusal::TooLarge(max_bytes));
    }
    let bytes = read_limited(body, max_bytes).await?;
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

/// The body, refused once it passes `max_bytes` (whether or not a Content-Length said so).
async fn read_limited(body: Body, max_bytes: i64) -> Result<Vec<u8>, Refusal> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|e| {
            tracing::warn!("Request body unreadable: {e}");
            Refusal::Unreadable
        })?;
        if (bytes.len() + frame.len()) as i64 > max_bytes {
            return Err(Refusal::TooLarge(max_bytes));
        }
        bytes.extend_from_slice(&frame);
    }
    Ok(bytes)
}

/// Why an encrypted request body is refused before the route runs.
enum Refusal {
    /// Kotlin `EncryptedPayloadException`, with the route's limit.
    TooLarge(i64),
    Unreadable,
}

impl Refusal {
    fn into_response(self) -> Response {
        match self {
            // What Kotlin's `StatusPages` answers for an `EncryptedPayloadException`.
            Self::TooLarge(max_bytes) => {
                tracing::warn!(
                    "Rejected oversized encrypted request: {}",
                    too_large("encrypted request", max_bytes)
                );
                fail_response_with(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    StandardErrorCode::INVALID_PARAMETER,
                    "Encrypted payload exceeds route limit",
                )
            }
            Self::Unreadable => fail_response(StandardErrorCode::UNKNOWN_ERROR),
        }
    }
}

/// Why [`ReceivedBody`] has no body. Kotlin throws a `PasteException` from `receive`, which
/// each route maps itself (most check `isDecryptFail`).
#[derive(Debug, PartialEq, Eq)]
pub enum ReceiveError {
    /// The request is secure but the peer has no key (Kotlin `ENCRYPT_FAIL`).
    EncryptFail,
    /// The body does not decrypt with the peer's key, an empty body included (Kotlin
    /// `DECRYPT_FAIL`): the two devices' keys have diverged.
    DecryptFail,
    /// Over the route's limit.
    TooLarge,
    Unreadable,
}

/// Kotlin `call.receive` behind the decrypt plugin: the request body, decrypted when the
/// request is secure. Routes decode it with `receive_json`.
///
/// As an extractor it reads the body before the route runs. A route with checks that must
/// come first (or that must not read the body at all when they fail) takes the `Request` and
/// calls [`receive_body`] after them.
pub struct ReceivedBody(pub Result<Bytes, ReceiveError>);

impl<S: Send + Sync> FromRequest<S> for ReceivedBody {
    type Rejection = Infallible;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Infallible> {
        Ok(Self(receive_body(request).await))
    }
}

/// The body of `request`, decrypted when it is secure. A plain body is bounded by the same
/// per-route limit as an encrypted one (Kotlin sets none). File uploads and pulls reach
/// this read after authorization without any earlier body buffering.
pub async fn receive_body(request: Request) -> Result<Bytes, ReceiveError> {
    let secure_peer = request.extensions().get::<SecurePeer>().cloned();
    let path = request.uri().path().to_owned();
    let max_bytes = request_ciphertext_limit(&path);
    let declared_length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok());
    if declared_length.is_some_and(|length| length > max_bytes) {
        tracing::warn!("Request Content-Length over {max_bytes} bytes: {path}");
        return Err(ReceiveError::TooLarge);
    }
    let body =
        read_limited(request.into_body(), max_bytes)
            .await
            .map_err(|refusal| match refusal {
                Refusal::TooLarge(_) => {
                    tracing::warn!("Request body over {max_bytes} bytes: {path}");
                    ReceiveError::TooLarge
                }
                Refusal::Unreadable => ReceiveError::Unreadable,
            })?;
    let Some(SecurePeer { processor }) = secure_peer else {
        return Ok(Bytes::from(body));
    };
    let processor = processor.ok_or(ReceiveError::EncryptFail)?;
    processor.decrypt(&body).map(Bytes::from).map_err(|_| {
        // Expected when the peers' keys have diverged: the peer re-pairs on DECRYPT_FAIL.
        tracing::warn!("Decrypt fail: {path}");
        ReceiveError::DecryptFail
    })
}

async fn encrypt_response(response: Response, processor: Arc<SecureMessageProcessor>) -> Response {
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts
        .headers
        .entry(HEADER_SECURE)
        .or_insert_with(|| HeaderValue::from_static("1"));
    if has_content_type(&parts.headers, "application/octet-stream") {
        let records = body
            .into_data_stream()
            .map(move |frame| frame.map(|bytes| Bytes::from(encrypt_records(&processor, &bytes))));
        return Response::from_parts(parts, Body::from_stream(records));
    }
    let plaintext = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(plaintext) => plaintext,
        Err(e) => {
            tracing::error!("Response body unreadable: {e}");
            return fail_response(StandardErrorCode::UNKNOWN_ERROR);
        }
    };
    let encrypted = processor.encrypt(&plaintext);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(encrypted.len()));
    Response::from_parts(parts, Body::from(encrypted))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use crosspaste_core::net::fail::FailResponse;
    use crosspaste_crypto::SecureKeyPair;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::{ClientApiError, ClientApiResult, request_json};
    use crate::net::paste_client::{
        DEFAULT_TIMEOUT, HEADER_TARGET_APP_INSTANCE_ID, PasteClient, Target,
    };
    use crate::server::PasteServer;

    const SERVER_ID: &str = "server-app";
    const CLIENT_ID: &str = "client-app";
    /// Over two 256 KiB records.
    const FILE_SIZE: usize = 600 * 1024;

    fn file() -> Vec<u8> {
        (0..FILE_SIZE).map(|i| (i % 251) as u8).collect()
    }

    /// How Kotlin routes answer a failed `receive`.
    fn receive_failure(error: ReceiveError) -> Response {
        fail_response(match error {
            ReceiveError::EncryptFail => StandardErrorCode::ENCRYPT_FAIL,
            ReceiveError::DecryptFail => StandardErrorCode::DECRYPT_FAIL,
            ReceiveError::TooLarge | ReceiveError::Unreadable => StandardErrorCode::UNKNOWN_ERROR,
        })
    }

    async fn echo_json(ReceivedBody(body): ReceivedBody) -> Response {
        match body {
            Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
            Err(error) => receive_failure(error),
        }
    }

    /// Kotlin `validateHeartbeat`'s order: the target is checked before the body is read.
    async fn heartbeat(headers: HeaderMap, body: ReceivedBody) -> Response {
        let target = headers.get(HEADER_TARGET_APP_INSTANCE_ID);
        if target.and_then(|value| value.to_str().ok()) != Some(SERVER_ID) {
            return fail_response(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
        }
        echo_json(body).await
    }

    async fn info() -> Response {
        axum::Json(json!({"ok": true})).into_response()
    }

    async fn stream_file() -> Response {
        let chunks = file()
            .chunks(100_000)
            .map(|chunk| Ok::<_, std::io::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let body = Body::from_stream(futures_util::stream::iter(chunks));
        ([(header::CONTENT_TYPE, "application/octet-stream")], body).into_response()
    }

    async fn refuse() -> Response {
        fail_response(StandardErrorCode::INVALID_PARAMETER)
    }

    fn router(server_store: Arc<SecureStore>) -> Router {
        Router::new()
            .route("/echo", post(echo_json))
            .route("/heartbeat", post(heartbeat))
            .route("/info", get(info))
            .route("/file", get(stream_file))
            .route("/refuse", post(refuse))
            .layer(axum::middleware::from_fn_with_state(
                server_store,
                server_encryption,
            ))
    }

    struct Peers {
        server: PasteServer,
        client: PasteClient,
        client_store: Arc<SecureStore>,
        server_store: Arc<SecureStore>,
        to: HostAndPort,
    }

    /// A server and a client that trust each other.
    async fn peers() -> Peers {
        let server_store = Arc::new(SecureStore::in_memory());
        let client_store = Arc::new(SecureStore::in_memory());
        trust(&server_store, CLIENT_ID, client_store.secure_key_pair());
        trust(&client_store, SERVER_ID, server_store.secure_key_pair());
        let server = PasteServer::new(
            0,
            router(server_store.clone()),
            tokio::sync::watch::channel(0).0,
        );
        let port = server.start().await.unwrap();
        Peers {
            server,
            client: PasteClient::new(CLIENT_ID.into(), client_store.clone()),
            client_store,
            server_store,
            to: HostAndPort::new("127.0.0.1", port),
        }
    }

    fn trust(store: &SecureStore, peer: &str, peer_key_pair: &SecureKeyPair) {
        store
            .save_crypt_public_key(peer, &peer_key_pair.crypt_public_key_bytes())
            .unwrap();
    }

    fn secure_to(app_instance_id: &str) -> Option<Target<'_>> {
        Some(Target {
            app_instance_id,
            secure: true,
        })
    }

    const SECURE: Option<Target> = Some(Target {
        app_instance_id: SERVER_ID,
        secure: true,
    });

    impl Peers {
        async fn post(
            &self,
            path: &str,
            target: Option<Target<'_>>,
            message: &Value,
        ) -> ClientApiResult<Value> {
            let url = self.to.url(path);
            request_json(
                self.client
                    .post(message, target, &url, DEFAULT_TIMEOUT)
                    .await,
            )
        }

        async fn echo(
            &self,
            target: Option<Target<'_>>,
            message: &Value,
        ) -> ClientApiResult<Value> {
            self.post("echo", target, message).await
        }

        /// Sends `body` as is, with the secure headers.
        async fn raw_secure(&self, path: &str, body: Vec<u8>) -> reqwest::Response {
            http()
                .post(self.to.url(path))
                .header(HEADER_APP_INSTANCE_ID, CLIENT_ID)
                .header(HEADER_SECURE, "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await
                .unwrap()
        }
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    fn failure(code: StandardErrorCode) -> ClientApiError {
        failure_with(code, code.name())
    }

    fn failure_with(code: StandardErrorCode, message: &str) -> ClientApiError {
        ClientApiError::Failure(FailResponse {
            error_code: code.code(),
            message: message.into(),
        })
    }

    async fn fail_code(response: reqwest::Response) -> (u16, i32) {
        let status = response.status().as_u16();
        let body: FailResponse = response.json().await.unwrap();
        (status, body.error_code)
    }

    #[tokio::test]
    async fn secure_json_round_trips_encrypted() {
        let peers = peers().await;
        let message = json!({"text": "hello", "n": 1});
        assert_eq!(peers.echo(SECURE, &message).await, Ok(message.clone()));

        // On the wire the server expects ciphertext and answers with ciphertext.
        let plaintext = serde_json::to_vec(&message).unwrap();
        let response = peers.raw_secure("echo", plaintext.clone()).await;
        assert_eq!(
            fail_code(response).await,
            (400, StandardErrorCode::DECRYPT_FAIL.code())
        );
        let processor = peers.client_store.get_message_processor(SERVER_ID).unwrap();
        let response = peers
            .raw_secure("echo", processor.encrypt(&plaintext))
            .await;
        assert_eq!(response.status(), 200);
        let encrypted = response.bytes().await.unwrap();
        assert_ne!(encrypted.as_ref(), plaintext.as_slice());
        assert_eq!(processor.decrypt(&encrypted).unwrap(), plaintext);
        peers.server.stop().await;
    }

    #[tokio::test]
    async fn secure_get_decrypts_a_json_response() {
        let peers = peers().await;
        let url = peers.to.url("info");
        let sent = peers.client.get(SECURE, &url, DEFAULT_TIMEOUT).await;
        assert_eq!(request_json::<Value>(sent), Ok(json!({"ok": true})));
    }

    #[tokio::test]
    async fn binary_responses_stream_as_records() {
        let peers = peers().await;
        let url = peers.to.url("file");
        let response = peers
            .client
            .get(SECURE, &url, DEFAULT_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(response.body, file());

        let plain = peers.client.get(None, &url, DEFAULT_TIMEOUT).await.unwrap();
        assert_eq!(plain.body, file());
    }

    #[tokio::test]
    async fn plain_requests_pass_through() {
        let peers = peers().await;
        let message = json!({"text": "plain"});
        let not_secure = Some(Target {
            app_instance_id: SERVER_ID,
            secure: false,
        });
        assert_eq!(peers.echo(None, &message).await, Ok(message.clone()));
        assert_eq!(peers.echo(not_secure, &message).await, Ok(message));
    }

    #[tokio::test]
    async fn diverged_keys_are_decrypt_fail() {
        let peers = peers().await;
        trust(&peers.client_store, SERVER_ID, &SecureKeyPair::generate());
        let error = peers.echo(SECURE, &json!({})).await.unwrap_err();
        // About 1 in 256 wrong keys still pass the PKCS#7 padding check: the route then
        // answers, and the client cannot decrypt (or decode) the response.
        assert!(
            matches!(
                &error,
                ClientApiError::DecryptFail | ClientApiError::UnknownError
            ) || error == failure(StandardErrorCode::DECRYPT_FAIL),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn empty_secure_body_is_decrypt_fail() {
        let peers = peers().await;
        let response = peers.raw_secure("echo", Vec::new()).await;
        assert_eq!(
            fail_code(response).await,
            (400, StandardErrorCode::DECRYPT_FAIL.code())
        );
    }

    #[tokio::test]
    async fn untrusted_peers_are_encrypt_fail() {
        let peers = peers().await;
        let stranger = PasteClient::new(CLIENT_ID.into(), Arc::new(SecureStore::in_memory()));
        let url = peers.to.url("echo");
        // The client has no key for the server: nothing is sent.
        let sent = stranger
            .post(&json!({}), SECURE, &url, DEFAULT_TIMEOUT)
            .await;
        assert_eq!(sent.unwrap_err(), ClientApiError::EncryptFail);

        // The server has no key for the client: reading the body fails, and so does
        // encrypting the answer of a route that reads none.
        peers
            .server_store
            .delete_crypt_public_key(CLIENT_ID)
            .unwrap();
        let unknown = peers.raw_secure("echo", vec![0; 32]).await;
        assert_eq!(
            fail_code(unknown).await,
            (500, StandardErrorCode::ENCRYPT_FAIL.code())
        );
        let url = peers.to.url("info");
        let sent = peers.client.get(SECURE, &url, DEFAULT_TIMEOUT).await;
        assert_eq!(
            request_json::<Value>(sent),
            Err(failure(StandardErrorCode::ENCRYPT_FAIL))
        );
    }

    /// A heartbeat that reaches the wrong device (its address now belongs to this one) must
    /// be told so, not that the keys differ: on a key error the peer would forget the key of
    /// the device it meant to reach.
    #[tokio::test]
    async fn route_checks_run_before_the_body_is_decrypted() {
        let peers = peers().await;
        trust(
            &peers.client_store,
            "other-device",
            &SecureKeyPair::generate(),
        );
        let elsewhere = secure_to("other-device");
        let not_match = failure(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
        assert_eq!(
            peers.post("heartbeat", elsewhere, &json!({})).await,
            Err(not_match.clone())
        );
        peers
            .server_store
            .delete_crypt_public_key(CLIENT_ID)
            .unwrap();
        assert_eq!(
            peers.post("heartbeat", elsewhere, &json!({})).await,
            Err(not_match)
        );
    }

    #[tokio::test]
    async fn a_secure_request_with_an_unreadable_caller_is_encrypt_fail() {
        let peers = peers().await;
        let response = http()
            .get(peers.to.url("info"))
            .header(
                HEADER_APP_INSTANCE_ID,
                HeaderValue::from_bytes(b"\xff").unwrap(),
            )
            .header(HEADER_SECURE, "1")
            .send()
            .await
            .unwrap();
        assert_eq!(
            fail_code(response).await,
            (500, StandardErrorCode::ENCRYPT_FAIL.code())
        );
    }

    #[tokio::test]
    async fn oversized_requests_are_refused_before_decrypting() {
        let peers = peers().await;
        // Past the 1 MiB control-frame limit once encrypted.
        let large = json!({"text": "x".repeat(1024 * 1024 + 100)});
        // The server answers from the Content-Length without reading the body, so the client,
        // still writing, may see the connection close before it reads the 413.
        let refused = peers.echo(SECURE, &large).await.unwrap_err();
        let too_large = failure_with(
            StandardErrorCode::INVALID_PARAMETER,
            "Encrypted payload exceeds route limit",
        );
        assert!(
            refused == too_large || refused == ClientApiError::UnknownError,
            "{refused:?}"
        );
    }

    /// A plain body read by a route is bounded by the same route limit.
    #[tokio::test]
    async fn plain_bodies_are_bounded_too() {
        let frames = (0..17).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 64 * 1024])));
        let request = Request::post("/echo")
            .header(HEADER_APP_INSTANCE_ID, CLIENT_ID)
            .body(Body::from_stream(futures_util::stream::iter(frames)))
            .unwrap();
        let response = router(Arc::new(SecureStore::in_memory()))
            .oneshot(request)
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: FailResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(body.error_code, StandardErrorCode::UNKNOWN_ERROR.code());
    }

    /// Without a Content-Length the limit is enforced while reading.
    #[tokio::test]
    async fn oversized_streamed_requests_are_refused() {
        let server_store = Arc::new(SecureStore::in_memory());
        let client_keys = SecureKeyPair::generate();
        trust(&server_store, CLIENT_ID, &client_keys);
        let frames = (0..17).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 64 * 1024])));
        let request = Request::post("/echo")
            .header(HEADER_APP_INSTANCE_ID, CLIENT_ID)
            .header(HEADER_SECURE, "1")
            .body(Body::from_stream(futures_util::stream::iter(frames)))
            .unwrap();
        assert!(request.headers().get(header::CONTENT_LENGTH).is_none());

        let response = router(server_store).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: FailResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(body.error_code, StandardErrorCode::INVALID_PARAMETER.code());
    }

    #[tokio::test]
    async fn failures_are_not_encrypted() {
        let peers = peers().await;
        let url = peers.to.url("refuse");
        let sent = peers
            .client
            .post(&json!({}), SECURE, &url, DEFAULT_TIMEOUT)
            .await;
        assert_eq!(
            request_json::<Value>(sent),
            Err(failure(StandardErrorCode::INVALID_PARAMETER))
        );
    }
}
