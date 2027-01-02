//! Local HTTP/1.1 client over Unix domain socket (macOS/Linux) or loopback TCP (Windows)
//! talking to `/cli/*` (1:1 port of Kotlin `CliClient.kt`).

use std::fmt;
use std::time::Duration;

use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite};

use crosspaste_cli_protocol::api::{
    CLI_API_VERSION, CLI_AUTH_TOKEN_HEADER, CLI_IMAGE_HEIGHT_HEADER, CLI_IMAGE_WIDTH_HEADER,
};
use crosspaste_cli_protocol::endpoint::CliEndpoint;
use crosspaste_cli_protocol::image::{CliRawImage, MAX_BOX_PX};

/// Default per-request timeout; long-running pair calls override per call.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a `/cli/watch` stream may stay silent before the connection counts as broken
/// (server heartbeats every 10s, so 30s = 3 missed beats).
pub const STREAM_SILENCE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum CliClientError {
    AppNotRunning,
    Http {
        status: u16,
        message: String,
        has_server_message: bool,
    },
    Other(String),
}

impl fmt::Display for CliClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AppNotRunning => {
                write!(
                    f,
                    "CrossPaste is not running. Please start the application first."
                )
            }
            Self::Http { message, .. } | Self::Other(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for CliClientError {}

#[derive(Deserialize)]
struct ErrorMessage {
    message: String,
}

#[derive(Debug, Clone)]
pub struct CliClient {
    endpoint: CliEndpoint,
}

impl CliClient {
    pub fn new(endpoint: CliEndpoint) -> Self {
        Self { endpoint }
    }

    pub fn endpoint(&self) -> &CliEndpoint {
        &self.endpoint
    }

    pub fn has_api_version_mismatch(&self) -> bool {
        self.endpoint.api_version != CLI_API_VERSION
    }

    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        timeout: Option<Duration>,
    ) -> Result<T, CliClientError> {
        let (status, _headers, body) = self
            .send_request(
                Method::GET,
                path,
                None,
                timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT),
            )
            .await?;
        decode_json_response(status, &body)
    }

    pub async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &str,
        timeout: Option<Duration>,
    ) -> Result<T, CliClientError> {
        let (status, _headers, resp_body) = self
            .send_request(
                Method::POST,
                path,
                Some(body.as_bytes().to_vec()),
                timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT),
            )
            .await?;
        decode_json_response(status, &resp_body)
    }

    pub async fn put_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &str,
        timeout: Option<Duration>,
    ) -> Result<T, CliClientError> {
        let (status, _headers, resp_body) = self
            .send_request(
                Method::PUT,
                path,
                Some(body.as_bytes().to_vec()),
                timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT),
            )
            .await?;
        decode_json_response(status, &resp_body)
    }

    pub async fn delete_json<T: DeserializeOwned>(
        &self,
        path: &str,
        timeout: Option<Duration>,
    ) -> Result<T, CliClientError> {
        let (status, _headers, resp_body) = self
            .send_request(
                Method::DELETE,
                path,
                None,
                timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT),
            )
            .await?;
        decode_json_response(status, &resp_body)
    }

    pub async fn get_raw_image(
        &self,
        id: i64,
        index: usize,
        max_width: u32,
        max_height: u32,
    ) -> Result<CliRawImage, CliClientError> {
        let box_w = max_width.clamp(1, MAX_BOX_PX);
        let box_h = max_height.clamp(1, MAX_BOX_PX);
        let path =
            format!("/cli/paste/{id}/image?index={index}&maxWidth={box_w}&maxHeight={box_h}");
        let (status, headers, body) = self
            .send_request(Method::GET, &path, None, DEFAULT_REQUEST_TIMEOUT)
            .await?;
        if !status.is_success() {
            return Err(http_error(status, &body));
        }
        let width = headers
            .get(CLI_IMAGE_WIDTH_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let height = headers
            .get(CLI_IMAGE_HEIGHT_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let (Some(width), Some(height)) = (width, height) else {
            return Err(CliClientError::Other(
                "Unexpected image dimensions from CrossPaste.".into(),
            ));
        };
        if !(1..=MAX_BOX_PX).contains(&width) || !(1..=MAX_BOX_PX).contains(&height) {
            return Err(CliClientError::Other(format!(
                "Unexpected image dimensions from CrossPaste: {width} x {height}"
            )));
        }
        let expected = (width as usize) * (height as usize) * 4;
        if body.len() != expected {
            return Err(CliClientError::Other(format!(
                "Image payload size {} does not match {width} x {height} RGBA.",
                body.len()
            )));
        }
        Ok(CliRawImage {
            width,
            height,
            rgba: body,
        })
    }

    /// Opens a long-lived NDJSON streaming GET (for `/cli/watch`), invoking `on_line` for every
    /// non-empty line and ignoring blank heartbeat lines. Ends with [`CliClientError::AppNotRunning`]
    /// when the stream closes or goes silent beyond [`STREAM_SILENCE_TIMEOUT`].
    pub async fn stream_lines<F>(&self, path: &str, mut on_line: F) -> Result<(), CliClientError>
    where
        F: FnMut(String),
    {
        if let Some(addr) = self.endpoint.socket_path.strip_prefix("tcp://") {
            let stream = tokio::time::timeout(
                DEFAULT_REQUEST_TIMEOUT,
                tokio::net::TcpStream::connect(addr),
            )
            .await
            .map_err(|_| CliClientError::AppNotRunning)?
            .map_err(|_| CliClientError::AppNotRunning)?;
            stream_lines_over_io(
                stream,
                path,
                self.endpoint.auth_token.as_deref(),
                &mut on_line,
            )
            .await
        } else {
            #[cfg(unix)]
            {
                let stream = tokio::time::timeout(
                    DEFAULT_REQUEST_TIMEOUT,
                    tokio::net::UnixStream::connect(&self.endpoint.socket_path),
                )
                .await
                .map_err(|_| CliClientError::AppNotRunning)?
                .map_err(|_| CliClientError::AppNotRunning)?;
                stream_lines_over_io(
                    stream,
                    path,
                    self.endpoint.auth_token.as_deref(),
                    &mut on_line,
                )
                .await
            }
            #[cfg(not(unix))]
            {
                let _ = (path, &mut on_line);
                Err(CliClientError::Other(
                    "Unix domain sockets are not supported on this platform.".into(),
                ))
            }
        }
    }

    async fn send_request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), CliClientError> {
        let auth_token = self.endpoint.auth_token.as_deref();
        let fut = async {
            if let Some(addr) = self.endpoint.socket_path.strip_prefix("tcp://") {
                let stream = tokio::net::TcpStream::connect(addr)
                    .await
                    .map_err(|_| CliClientError::AppNotRunning)?;
                send_over_io(stream, method, path, body, auth_token).await
            } else {
                #[cfg(unix)]
                {
                    let stream = tokio::net::UnixStream::connect(&self.endpoint.socket_path)
                        .await
                        .map_err(|_| CliClientError::AppNotRunning)?;
                    send_over_io(stream, method, path, body, auth_token).await
                }
                #[cfg(not(unix))]
                {
                    let _ = (method, path, body, auth_token);
                    Err(CliClientError::Other(
                        "Unix domain sockets are not supported on this platform.".into(),
                    ))
                }
            }
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| CliClientError::Other("Request timed out.".into()))?
    }
}

async fn send_over_io<IO>(
    io: IO,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    auth_token: Option<&str>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), CliClientError>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http1::handshake(TokioIo::new(io))
        .await
        .map_err(|_| CliClientError::AppNotRunning)?;

    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONNECTION, "close");

    if let Some(token) = auth_token {
        builder = builder.header(CLI_AUTH_TOKEN_HEADER, token);
    }

    let payload = match body {
        Some(bytes) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::from(bytes)
        }
        None => Bytes::new(),
    };

    let req = builder
        .body(Full::new(payload))
        .map_err(|e| CliClientError::Other(format!("Failed to build request: {e}")))?;

    let resp = sender
        .send_request(req)
        .await
        .map_err(|e| CliClientError::Other(format!("Request failed: {e}")))?;

    let status = resp.status();
    let headers = resp.headers().clone();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| CliClientError::Other(format!("Failed to read response body: {e}")))?;
    conn_task.abort();

    Ok((status, headers, collected.to_bytes().to_vec()))
}

async fn stream_lines_over_io<IO, F>(
    io: IO,
    path: &str,
    auth_token: Option<&str>,
    on_line: &mut F,
) -> Result<(), CliClientError>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: FnMut(String),
{
    let (mut sender, conn) = http1::handshake(TokioIo::new(io))
        .await
        .map_err(|_| CliClientError::AppNotRunning)?;

    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(token) = auth_token {
        builder = builder.header(CLI_AUTH_TOKEN_HEADER, token);
    }
    let req = builder
        .body(Full::new(Bytes::new()))
        .map_err(|e| CliClientError::Other(format!("Failed to build request: {e}")))?;

    let resp = tokio::time::timeout(DEFAULT_REQUEST_TIMEOUT, sender.send_request(req))
        .await
        .map_err(|_| CliClientError::AppNotRunning)?
        .map_err(|_| CliClientError::AppNotRunning)?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp
            .into_body()
            .collect()
            .await
            .map(|c| c.to_bytes().to_vec())
            .unwrap_or_default();
        conn_task.abort();
        return Err(http_error(status, &body));
    }

    let mut body = resp.into_body();
    let mut pending = Vec::<u8>::new();

    loop {
        let next = tokio::time::timeout(STREAM_SILENCE_TIMEOUT, body.frame()).await;
        match next {
            Err(_) => {
                conn_task.abort();
                return Err(CliClientError::AppNotRunning);
            }
            Ok(None) => {
                conn_task.abort();
                return Err(CliClientError::AppNotRunning);
            }
            Ok(Some(Err(_))) => {
                conn_task.abort();
                return Err(CliClientError::AppNotRunning);
            }
            Ok(Some(Ok(frame))) => {
                if let Some(chunk) = frame.data_ref() {
                    pending.extend_from_slice(chunk);
                    while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                        let mut line_bytes: Vec<u8> = pending.drain(..=pos).collect();
                        if line_bytes.ends_with(b"\n") {
                            line_bytes.pop();
                        }
                        if line_bytes.ends_with(b"\r") {
                            line_bytes.pop();
                        }
                        if !line_bytes.is_empty() {
                            let line = String::from_utf8_lossy(&line_bytes).into_owned();
                            on_line(line);
                        }
                    }
                }
            }
        }
    }
}

fn decode_json_response<T: DeserializeOwned>(
    status: StatusCode,
    body: &[u8],
) -> Result<T, CliClientError> {
    if !status.is_success() {
        return Err(http_error(status, body));
    }
    serde_json::from_slice::<T>(body)
        .map_err(|e| CliClientError::Other(format!("Unexpected response from CrossPaste: {e}")))
}

fn http_error(status: StatusCode, body: &[u8]) -> CliClientError {
    let server_message = serde_json::from_slice::<ErrorMessage>(body)
        .ok()
        .map(|m| m.message);
    let has_server_message = server_message.is_some();
    let message = server_message.unwrap_or_else(|| format!("Request failed with status {status}"));
    CliClientError::Http {
        status: status.as_u16(),
        message,
        has_server_message,
    }
}
