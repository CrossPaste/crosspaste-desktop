//! Direct client-to-R2 streaming blob transport (`CloudBlobTransferClient`) over presigned URLs.
//!
//! All encryption and decryption stream through `CloudEnvelope` v2 4 MiB AEAD chunks so 100 MiB
//! transfers keep live memory bounded to `O(4 MiB)` without buffering full files in RAM or
//! proxying blob bytes through Cloudflare Workers.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use crosspaste_crypto::cloud_envelope::{
    CloudBlobDecryptResult, CloudBlobDownloadCheckpoint, CloudBlobEncryptResult,
    CloudEnvelopeError, CloudEnvelopeErrorReason, DecryptBlobV2Options,
    compute_encrypted_blob_size, compute_sha256_hex_and_size, decrypt_blob_v2,
    decrypt_blob_v2_from_checkpoint, encrypt_blob_v2, verify_plaintext_sha256,
};
use futures_util::StreamExt;
use reqwest::header::{
    CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RANGE,
    RETRY_AFTER, USER_AGENT,
};
use tokio::sync::mpsc;
use tracing::{error, warn};

use crate::account::client::BoxFuture;
use crate::account::sync_models::{CloudDownloadTarget, CloudUploadTarget};
use crate::account::types::{CloudFailure, CloudResult};
use crate::concurrency::lock;
use crate::config::{ConfigManager, ProxyType};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const UPLOAD_STREAM_SLICE_BYTES: usize = 256 * 1024;
const UPLOAD_CHANNEL_CAPACITY: usize = 4;
const DOWNLOAD_CHANNEL_CAPACITY: usize = 8;
const MAX_CACHED_PROXY_CLIENTS: usize = 8;
const MAX_ERROR_BODY_SNIPPET: usize = 256;

/// Error code emitted when R2 returns HTTP 403 for an expired presigned PUT/GET URL.
pub const ERROR_PRESIGNED_EXPIRED: &str = "presigned_expired";
/// Error code emitted when R2 returns HTTP 416 Range Not Satisfiable (download must restart at 0).
pub const ERROR_RANGE_RESET_REQUIRED: &str = "range_reset_required";
/// Error code emitted when the local source file changed or vanished during streaming upload.
pub const ERROR_SOURCE_MODIFIED: &str = "source_file_modified";
/// Error code emitted when local AEAD encryption fails before/during upload.
pub const ERROR_CRYPTO_FAILED: &str = "blob_crypto_failed";
/// Error code emitted when AEAD tag verification, SHA-256 verification, or plaintext size fails.
pub const ERROR_INTEGRITY_MISMATCH: &str = "blob_integrity_mismatch";
/// Error code emitted when a download stream terminates mid-transfer (retryable with Range resume).
pub const ERROR_STREAM_TRUNCATED: &str = "stream_truncated";

pub type BlobProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;
pub type BlobCheckpointCallback = Arc<dyn Fn(CloudBlobDownloadCheckpoint) + Send + Sync>;

/// Parameters for streaming a single local file directly to an R2 presigned PUT URL.
pub struct CloudBlobUploadRequest<'a> {
    pub target: &'a CloudUploadTarget,
    pub key: &'a [u8],
    pub account_id: &'a str,
    pub item_id: &'a str,
    pub blob_idx: i32,
    pub source_path: &'a Path,
    pub expected_plaintext_size: u64,
    pub expected_plaintext_sha256: &'a str,
    pub chunk_size: u32,
    pub on_progress: Option<BlobProgressCallback>,
}

/// Parameters for streaming a single R2 presigned GET blob into a local temporary file.
pub struct CloudBlobDownloadRequest<'a> {
    pub target: &'a CloudDownloadTarget,
    pub key: &'a [u8],
    pub account_id: &'a str,
    pub item_id: &'a str,
    pub blob_idx: i32,
    pub destination_temp_path: &'a Path,
    pub expected_plaintext_size: u64,
    pub expected_plaintext_sha256: &'a str,
    pub resume_checkpoint: Option<CloudBlobDownloadCheckpoint>,
    pub on_chunk_verified: Option<BlobCheckpointCallback>,
    pub on_progress: Option<BlobProgressCallback>,
}

/// Direct client-to-R2 streaming blob transport interface.
pub trait CloudBlobTransferClient: Send + Sync {
    fn upload_encrypted_blob<'a>(
        &'a self,
        request: CloudBlobUploadRequest<'a>,
    ) -> BoxFuture<'a, CloudResult<CloudBlobEncryptResult>>;

    fn download_decrypted_blob<'a>(
        &'a self,
        request: CloudBlobDownloadRequest<'a>,
    ) -> BoxFuture<'a, CloudResult<CloudBlobDecryptResult>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
}

/// Production [`CloudBlobTransferClient`] backed by streaming `reqwest` (`O(4 MiB)` RAM).
///
/// Uses a dedicated HTTP client with `connect_timeout` + per-read idle timeout (`read_timeout`)
/// and NO fixed total request timeout so 100 MiB transfers on slow networks complete cleanly while
/// stalled sockets still abort promptly.
pub struct HttpCloudBlobTransferClient {
    config_manager: Option<Arc<ConfigManager>>,
    direct_client: Result<reqwest::Client, String>,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
}

impl HttpCloudBlobTransferClient {
    pub fn new(config_manager: Arc<ConfigManager>) -> Self {
        Self {
            config_manager: Some(config_manager),
            direct_client: build_r2_http_client(None).map_err(|e| e.to_string()),
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    pub fn direct() -> Self {
        Self {
            config_manager: None,
            direct_client: build_r2_http_client(None).map_err(|e| e.to_string()),
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    fn current_proxy_key(&self) -> Option<ProxyKey> {
        let cfg = self.config_manager.as_ref()?.current();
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

    fn http_client(&self) -> Result<reqwest::Client, CloudFailure> {
        if let Some(key) = self.current_proxy_key() {
            let mut cache = lock(&self.proxy_clients);
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }
            match build_r2_http_client(Some(&key)) {
                Ok(built) => {
                    if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                        cache.clear();
                    }
                    cache.insert(key, built.clone());
                    return Ok(built);
                }
                Err(err) => {
                    warn!(%err, "Failed to build proxied R2 HTTP client; falling back to direct");
                }
            }
        }
        self.direct_client.clone().map_err(CloudFailure::network)
    }
}

impl CloudBlobTransferClient for HttpCloudBlobTransferClient {
    fn upload_encrypted_blob<'a>(
        &'a self,
        req: CloudBlobUploadRequest<'a>,
    ) -> BoxFuture<'a, CloudResult<CloudBlobEncryptResult>> {
        Box::pin(async move { self.upload_inner(req).await })
    }

    fn download_decrypted_blob<'a>(
        &'a self,
        req: CloudBlobDownloadRequest<'a>,
    ) -> BoxFuture<'a, CloudResult<CloudBlobDecryptResult>> {
        Box::pin(async move { self.download_inner(req).await })
    }
}

impl HttpCloudBlobTransferClient {
    async fn upload_inner(
        &self,
        req: CloudBlobUploadRequest<'_>,
    ) -> CloudResult<CloudBlobEncryptResult> {
        if req.target.url.trim().is_empty() {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                "Blank presigned upload URL for blob idx={}",
                req.blob_idx
            ))));
        }

        let expected_cipher_size =
            match compute_encrypted_blob_size(req.expected_plaintext_size, req.chunk_size) {
                Ok(size) => size,
                Err(err) => {
                    return CloudResult::Failed(CloudFailure {
                        status: Some(400),
                        code: Some(ERROR_CRYPTO_FAILED.to_owned()),
                        message: Some(err.to_string()),
                        ..CloudFailure::default()
                    });
                }
            };

        let meta = match fs::symlink_metadata(req.source_path) {
            Ok(meta) => meta,
            Err(err) => {
                return CloudResult::Failed(CloudFailure {
                    status: None,
                    code: Some(ERROR_SOURCE_MODIFIED.to_owned()),
                    message: Some(format!("Source file missing before R2 PUT: {err}")),
                    ..CloudFailure::default()
                });
            }
        };
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.len() != req.expected_plaintext_size
        {
            return CloudResult::Failed(CloudFailure {
                status: None,
                code: Some(ERROR_SOURCE_MODIFIED.to_owned()),
                message: Some(format!(
                    "Source file changed before R2 PUT (len={}, expected={})",
                    meta.len(),
                    req.expected_plaintext_size
                )),
                ..CloudFailure::default()
            });
        }

        let client = match self.http_client() {
            Ok(c) => c,
            Err(f) => return CloudResult::Failed(f),
        };

        let (tx, rx) = mpsc::channel::<Result<Bytes, io::Error>>(UPLOAD_CHANNEL_CAPACITY);
        let source_path = req.source_path.to_path_buf();
        let key = req.key.to_vec();
        let account_id = req.account_id.to_owned();
        let item_id = req.item_id.to_owned();
        let blob_idx = req.blob_idx;
        let expected_plain_size = req.expected_plaintext_size;
        let expected_plain_sha = req.expected_plaintext_sha256.to_owned();
        let chunk_size = req.chunk_size;
        let on_progress = req.on_progress.clone();

        let producer = tokio::task::spawn_blocking(
            move || -> Result<CloudBlobEncryptResult, UploadProducerError> {
                let file = File::open(&source_path)
                    .map_err(|e| UploadProducerError::SourceModified(e.to_string()))?;
                let meta = file
                    .metadata()
                    .map_err(|e| UploadProducerError::SourceModified(e.to_string()))?;
                if !meta.is_file() || meta.len() != expected_plain_size {
                    return Err(UploadProducerError::SourceModified(format!(
                        "source size changed to {} (expected {expected_plain_size})",
                        meta.len()
                    )));
                }

                // Cap reads to `expected_plain_size + 1` so a file growing concurrently during upload
                // fails immediately rather than exceeding the SigV4-signed `Content-Length`.
                let mut bounded_reader = ExactSizeGuardReader {
                    inner: file.take(expected_plain_size.saturating_add(1)),
                    read_bytes: 0,
                    expected_bytes: expected_plain_size,
                    exceeded_expected: false,
                };
                let mut writer = ChannelWriter::new(tx);
                let mut progress_adapter = on_progress.map(|cb| {
                    move |plain_done: u64, _cipher_done: u64| {
                        cb(plain_done, expected_plain_size);
                    }
                });
                let cb_ref: Option<&mut dyn FnMut(u64, u64)> = progress_adapter
                    .as_mut()
                    .map(|f| f as &mut dyn FnMut(u64, u64));

                let enc_result = encrypt_blob_v2(
                    &key,
                    &account_id,
                    &item_id,
                    blob_idx,
                    &mut bounded_reader,
                    &mut writer,
                    chunk_size,
                    cb_ref,
                );
                match enc_result {
                    Ok(result) => {
                        if result.plaintext_bytes != expected_plain_size {
                            writer.fail(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "source file shrank during upload",
                            ));
                            return Err(UploadProducerError::SourceModified(format!(
                                "encrypted {} bytes, expected {expected_plain_size}",
                                result.plaintext_bytes
                            )));
                        }
                        if !expected_plain_sha.is_empty()
                            && verify_plaintext_sha256(
                                &result.plaintext_sha256_hex,
                                &expected_plain_sha,
                            )
                            .is_err()
                        {
                            writer.fail(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "source file content changed during upload",
                            ));
                            return Err(UploadProducerError::SourceModified(
                                "source SHA-256 changed during R2 PUT".to_owned(),
                            ));
                        }
                        Ok(result)
                    }
                    Err(err) => {
                        if bounded_reader.exceeded_expected {
                            writer.fail(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "source file grew during upload",
                            ));
                            Err(UploadProducerError::SourceModified(
                                "source file grew during R2 PUT".to_owned(),
                            ))
                        } else if writer.consumer_dropped {
                            Err(UploadProducerError::ConsumerDropped)
                        } else {
                            writer.fail(io::Error::other(err.to_string()));
                            Err(UploadProducerError::Crypto(err))
                        }
                    }
                }
            },
        );

        let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let body = reqwest::Body::wrap_stream(body_stream);

        let mut request_builder = client.put(req.target.url.trim());
        let mut has_content_type = false;
        for (raw_name, raw_val) in &req.target.headers {
            if raw_name.eq_ignore_ascii_case("content-length") {
                continue;
            }
            if raw_name.eq_ignore_ascii_case("content-type") {
                has_content_type = true;
            }
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(raw_name.as_bytes()),
                HeaderValue::from_str(raw_val),
            ) {
                request_builder = request_builder.header(name, value);
            }
        }
        if !has_content_type {
            request_builder = request_builder.header(CONTENT_TYPE, "application/octet-stream");
        }
        request_builder = request_builder
            .header(CONTENT_LENGTH, expected_cipher_size)
            .body(body);

        let http_res = request_builder.send().await;
        let producer_res = producer.await;

        match http_res {
            Ok(response) => {
                let status = response.status().as_u16();
                let retry_after_seconds = parse_retry_after(response.headers());
                if (200..300).contains(&status) {
                    match producer_res {
                        Ok(Ok(enc)) => CloudResult::Ok(enc),
                        Ok(Err(UploadProducerError::SourceModified(msg))) => {
                            CloudResult::Failed(CloudFailure {
                                status: None,
                                code: Some(ERROR_SOURCE_MODIFIED.to_owned()),
                                message: Some(msg),
                                ..CloudFailure::default()
                            })
                        }
                        Ok(Err(UploadProducerError::Crypto(err))) => {
                            CloudResult::Failed(CloudFailure {
                                status: None,
                                code: Some(ERROR_CRYPTO_FAILED.to_owned()),
                                message: Some(err.to_string()),
                                ..CloudFailure::default()
                            })
                        }
                        Ok(Err(UploadProducerError::ConsumerDropped)) => CloudResult::Failed(
                            CloudFailure::network("Upload stream aborted unexpectedly"),
                        ),
                        Err(join_err) => CloudResult::Failed(CloudFailure::network(format!(
                            "Upload encryption worker panicked: {join_err}"
                        ))),
                    }
                } else {
                    if let Ok(Err(UploadProducerError::SourceModified(msg))) = &producer_res {
                        return CloudResult::Failed(CloudFailure {
                            status: None,
                            code: Some(ERROR_SOURCE_MODIFIED.to_owned()),
                            message: Some(msg.clone()),
                            ..CloudFailure::default()
                        });
                    }
                    let snippet = response
                        .text()
                        .await
                        .ok()
                        .map(|s| s.chars().take(MAX_ERROR_BODY_SNIPPET).collect::<String>());
                    let code = match status {
                        403 => ERROR_PRESIGNED_EXPIRED.to_owned(),
                        404 => CloudFailure::NOT_FOUND.to_owned(),
                        429 => CloudFailure::RATE_LIMITED.to_owned(),
                        _ => format!("r2_put_http_{status}"),
                    };
                    warn!(
                        item_id = req.item_id,
                        blob_idx = req.blob_idx,
                        status,
                        %code,
                        "R2 presigned PUT rejected"
                    );
                    CloudResult::Failed(CloudFailure {
                        status: Some(status),
                        code: Some(code),
                        message: snippet,
                        retry_after_seconds,
                        ..CloudFailure::default()
                    })
                }
            }
            Err(http_err) => {
                if let Ok(Err(UploadProducerError::SourceModified(msg))) = producer_res {
                    return CloudResult::Failed(CloudFailure {
                        status: None,
                        code: Some(ERROR_SOURCE_MODIFIED.to_owned()),
                        message: Some(msg),
                        ..CloudFailure::default()
                    });
                }
                if let Ok(Err(UploadProducerError::Crypto(err))) = producer_res {
                    return CloudResult::Failed(CloudFailure {
                        status: None,
                        code: Some(ERROR_CRYPTO_FAILED.to_owned()),
                        message: Some(err.to_string()),
                        ..CloudFailure::default()
                    });
                }
                warn!(
                    item_id = req.item_id,
                    blob_idx = req.blob_idx,
                    error = %http_err,
                    "R2 presigned PUT failed"
                );
                CloudResult::Failed(CloudFailure::network(http_err.to_string()))
            }
        }
    }

    async fn download_inner(
        &self,
        req: CloudBlobDownloadRequest<'_>,
    ) -> CloudResult<CloudBlobDecryptResult> {
        if req.target.url.trim().is_empty() {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(format!(
                "Blank presigned download URL for blob idx={}",
                req.blob_idx
            ))));
        }

        let client = match self.http_client() {
            Ok(c) => c,
            Err(f) => return CloudResult::Failed(f),
        };

        let valid_checkpoint = req.resume_checkpoint.filter(|cp| {
            cp.completed_chunks > 0
                && fs::symlink_metadata(req.destination_temp_path)
                    .is_ok_and(|m| m.is_file() && m.len() >= cp.plaintext_bytes_written)
        });

        let mut request_builder = client.get(req.target.url.trim());
        if let Some(cp) = valid_checkpoint {
            request_builder =
                request_builder.header(RANGE, format!("bytes={}-", cp.ciphertext_bytes_consumed));
        }

        let response = match request_builder.send().await {
            Ok(resp) => resp,
            Err(err) => {
                warn!(
                    item_id = req.item_id,
                    blob_idx = req.blob_idx,
                    error = %err,
                    "R2 presigned GET failed"
                );
                return CloudResult::Failed(CloudFailure::network(err.to_string()));
            }
        };

        let status = response.status().as_u16();
        let retry_after_seconds = parse_retry_after(response.headers());

        if status == 416 {
            let _ = fs::remove_file(req.destination_temp_path);
            return CloudResult::Failed(CloudFailure {
                status: Some(416),
                code: Some(ERROR_RANGE_RESET_REQUIRED.to_owned()),
                message: Some("R2 Range not satisfiable; resetting blob download".to_owned()),
                retry_after_seconds,
                ..CloudFailure::default()
            });
        }

        if status != 200 && status != 206 {
            let snippet = response
                .text()
                .await
                .ok()
                .map(|s| s.chars().take(MAX_ERROR_BODY_SNIPPET).collect::<String>());
            let code = match status {
                403 => ERROR_PRESIGNED_EXPIRED.to_owned(),
                404 => CloudFailure::NOT_FOUND.to_owned(),
                429 => CloudFailure::RATE_LIMITED.to_owned(),
                _ => format!("r2_get_http_{status}"),
            };
            warn!(
                item_id = req.item_id,
                blob_idx = req.blob_idx,
                status,
                %code,
                "R2 presigned GET rejected"
            );
            return CloudResult::Failed(CloudFailure {
                status: Some(status),
                code: Some(code),
                message: snippet,
                retry_after_seconds,
                ..CloudFailure::default()
            });
        }

        let effective_checkpoint = if status == 206 {
            match valid_checkpoint {
                Some(cp)
                    if content_range_starts_at(
                        response.headers(),
                        cp.ciphertext_bytes_consumed,
                    ) =>
                {
                    Some(cp)
                }
                _ => {
                    // Server returned 206 with unexpected Content-Range; reset safely.
                    let _ = fs::remove_file(req.destination_temp_path);
                    return CloudResult::Failed(CloudFailure {
                        status: Some(416),
                        code: Some(ERROR_RANGE_RESET_REQUIRED.to_owned()),
                        message: Some(
                            "R2 206 Content-Range start did not match checkpoint".to_owned(),
                        ),
                        ..CloudFailure::default()
                    });
                }
            }
        } else {
            // 200 OK returns the full object from byte 0 even if Range was sent.
            None
        };

        let (tx, rx) = mpsc::channel::<Result<Bytes, io::Error>>(DOWNLOAD_CHANNEL_CAPACITY);
        let dest_path = req.destination_temp_path.to_path_buf();
        let key = req.key.to_vec();
        let account_id = req.account_id.to_owned();
        let item_id = req.item_id.to_owned();
        let blob_idx = req.blob_idx;
        let expected_plain_size = req.expected_plaintext_size;
        let expected_plain_sha = req.expected_plaintext_sha256.to_owned();
        let on_chunk_verified = req.on_chunk_verified.clone();
        let on_progress = req.on_progress.clone();

        let consumer = tokio::task::spawn_blocking(
            move || -> Result<CloudBlobDecryptResult, CloudEnvelopeError> {
                let mut reader = ChannelReader::new(rx);
                let mut checkpoint_adapter =
                    on_chunk_verified.map(|cb| move |cp: CloudBlobDownloadCheckpoint| cb(cp));
                let mut progress_adapter = on_progress.map(|cb| {
                    move |plain_done: u64, _cipher_done: u64| {
                        cb(plain_done, expected_plain_size);
                    }
                });

                if let Some(cp) = effective_checkpoint {
                    let mut file = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&dest_path)
                        .map_err(|e| {
                            CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                        })?;
                    file.set_len(cp.plaintext_bytes_written).map_err(|e| {
                        CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                    })?;
                    file.seek(SeekFrom::Start(cp.plaintext_bytes_written))
                        .map_err(|e| {
                            CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                        })?;

                    let options = DecryptBlobV2Options {
                        expected_plaintext_sha256_hex: None,
                        expected_plaintext_bytes: Some(expected_plain_size),
                        on_chunk_verified: checkpoint_adapter
                            .as_mut()
                            .map(|f| f as &mut dyn FnMut(CloudBlobDownloadCheckpoint)),
                        on_progress: progress_adapter
                            .as_mut()
                            .map(|f| f as &mut dyn FnMut(u64, u64)),
                    };
                    let mut result = decrypt_blob_v2_from_checkpoint(
                        &key,
                        &account_id,
                        &item_id,
                        blob_idx,
                        cp,
                        &mut reader,
                        &mut file,
                        options,
                    )?;
                    file.sync_all().map_err(|e| {
                        CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                    })?;
                    drop(file);

                    let mut verify_file = File::open(&dest_path).map_err(|e| {
                        CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                    })?;
                    let (actual_sha, actual_size) = compute_sha256_hex_and_size(&mut verify_file)?;
                    if actual_size != expected_plain_size {
                        return Err(CloudEnvelopeError::new(
                            CloudEnvelopeErrorReason::InvalidPayload,
                            format!(
                                "resumed plaintext size {actual_size} != expected {expected_plain_size}"
                            ),
                        ));
                    }
                    if !expected_plain_sha.is_empty() {
                        verify_plaintext_sha256(&actual_sha, &expected_plain_sha)?;
                    }
                    result.plaintext_sha256_hex = actual_sha;
                    Ok(result)
                } else {
                    if let Some(parent) = dest_path.parent() {
                        fs::create_dir_all(parent).map_err(|e| {
                            CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                        })?;
                    }
                    let mut file = File::create(&dest_path).map_err(|e| {
                        CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                    })?;
                    let options = DecryptBlobV2Options {
                        expected_plaintext_sha256_hex: (!expected_plain_sha.is_empty())
                            .then_some(expected_plain_sha.as_str()),
                        expected_plaintext_bytes: Some(expected_plain_size),
                        on_chunk_verified: checkpoint_adapter
                            .as_mut()
                            .map(|f| f as &mut dyn FnMut(CloudBlobDownloadCheckpoint)),
                        on_progress: progress_adapter
                            .as_mut()
                            .map(|f| f as &mut dyn FnMut(u64, u64)),
                    };
                    let result = decrypt_blob_v2(
                        &key,
                        &account_id,
                        &item_id,
                        blob_idx,
                        &mut reader,
                        &mut file,
                        options,
                    )?;
                    file.sync_all().map_err(|e| {
                        CloudEnvelopeError::new(CloudEnvelopeErrorReason::Io, e.to_string())
                    })?;
                    Ok(result)
                }
            },
        );

        let mut byte_stream = response.bytes_stream();
        let mut stream_err: Option<String> = None;
        while let Some(chunk_res) = byte_stream.next().await {
            match chunk_res {
                Ok(chunk) => {
                    if !chunk.is_empty() && tx.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    stream_err = Some(msg.clone());
                    let _ = tx.send(Err(io::Error::other(msg))).await;
                    break;
                }
            }
        }
        drop(tx);

        match consumer.await {
            Ok(Ok(result)) => {
                if result.plaintext_bytes != req.expected_plaintext_size {
                    let _ = fs::remove_file(req.destination_temp_path);
                    return CloudResult::Failed(CloudFailure {
                        status: Some(422),
                        code: Some(ERROR_INTEGRITY_MISMATCH.to_owned()),
                        message: Some(format!(
                            "Decrypted size {} != expected {}",
                            result.plaintext_bytes, req.expected_plaintext_size
                        )),
                        ..CloudFailure::default()
                    });
                }
                CloudResult::Ok(result)
            }
            Ok(Err(err)) => match err.reason {
                CloudEnvelopeErrorReason::TruncatedData => {
                    // Network dropped mid-stream: preserve GCM-verified chunks in
                    // `destination_temp_path` so the next retry resumes via Range 206.
                    warn!(
                        item_id = req.item_id,
                        blob_idx = req.blob_idx,
                        error = %err,
                        "R2 download stream truncated; keeping verified checkpoint"
                    );
                    CloudResult::Failed(CloudFailure {
                        status: None,
                        code: Some(ERROR_STREAM_TRUNCATED.to_owned()),
                        message: Some(err.to_string()),
                        ..CloudFailure::default()
                    })
                }
                CloudEnvelopeErrorReason::Io => {
                    let msg = stream_err.unwrap_or_else(|| err.to_string());
                    warn!(
                        item_id = req.item_id,
                        blob_idx = req.blob_idx,
                        error = %msg,
                        "R2 download I/O error; preserving verified checkpoint"
                    );
                    CloudResult::Failed(CloudFailure {
                        status: None,
                        code: Some(ERROR_STREAM_TRUNCATED.to_owned()),
                        message: Some(msg),
                        ..CloudFailure::default()
                    })
                }
                CloudEnvelopeErrorReason::AuthenticationFailed
                | CloudEnvelopeErrorReason::Sha256Mismatch
                | CloudEnvelopeErrorReason::UnsupportedVersion
                | CloudEnvelopeErrorReason::InvalidChunkSize
                | CloudEnvelopeErrorReason::InvalidPayload
                | CloudEnvelopeErrorReason::InvalidKey
                | CloudEnvelopeErrorReason::InvalidInput
                | CloudEnvelopeErrorReason::ChunkLimitExceeded => {
                    // Cryptographic tampering or corrupt payload: wipe temp file immediately.
                    let _ = fs::remove_file(req.destination_temp_path);
                    error!(
                        item_id = req.item_id,
                        blob_idx = req.blob_idx,
                        reason = ?err.reason,
                        error = %err,
                        "R2 blob crypto verification failed"
                    );
                    CloudResult::Failed(CloudFailure {
                        status: Some(422),
                        code: Some(ERROR_INTEGRITY_MISMATCH.to_owned()),
                        message: Some(format!("{:?}: {err}", err.reason)),
                        ..CloudFailure::default()
                    })
                }
            },
            Err(join_err) => {
                let _ = fs::remove_file(req.destination_temp_path);
                CloudResult::Failed(CloudFailure::network(format!(
                    "Download decryption worker panicked: {join_err}"
                )))
            }
        }
    }
}

enum UploadProducerError {
    SourceModified(String),
    Crypto(CloudEnvelopeError),
    ConsumerDropped,
}

struct ExactSizeGuardReader<R> {
    inner: R,
    read_bytes: u64,
    expected_bytes: u64,
    exceeded_expected: bool,
}

impl<R: Read> Read for ExactSizeGuardReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read_bytes = self.read_bytes.saturating_add(n as u64);
        if self.read_bytes > self.expected_bytes {
            self.exceeded_expected = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source file grew beyond expected size",
            ));
        }
        Ok(n)
    }
}

struct ChannelWriter {
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
    consumer_dropped: bool,
}

impl ChannelWriter {
    fn new(tx: mpsc::Sender<Result<Bytes, io::Error>>) -> Self {
        Self {
            tx,
            consumer_dropped: false,
        }
    }

    fn fail(&mut self, err: io::Error) {
        let _ = self.tx.blocking_send(Err(err));
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        for slice in buf.chunks(UPLOAD_STREAM_SLICE_BYTES) {
            if self
                .tx
                .blocking_send(Ok(Bytes::copy_from_slice(slice)))
                .is_err()
            {
                self.consumer_dropped = true;
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "HTTP upload consumer dropped",
                ));
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChannelReader {
    rx: mpsc::Receiver<Result<Bytes, io::Error>>,
    current: Bytes,
    offset: usize,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<Result<Bytes, io::Error>>) -> Self {
        Self {
            rx,
            current: Bytes::new(),
            offset: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.offset >= self.current.len() {
            match self.rx.blocking_recv() {
                Some(Ok(chunk)) => {
                    self.current = chunk;
                    self.offset = 0;
                }
                Some(Err(err)) => return Err(err),
                None => return Ok(0),
            }
        }
        let available = &self.current[self.offset..];
        let to_copy = available.len().min(buf.len());
        buf[..to_copy].copy_from_slice(&available[..to_copy]);
        self.offset += to_copy;
        Ok(to_copy)
    }
}

fn parse_retry_after(headers: &HeaderMap) -> Option<u32> {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&secs| secs > 0)
}

fn content_range_starts_at(headers: &HeaderMap, expected_start: u64) -> bool {
    let Some(raw) = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(rest) = raw.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((start_str, _)) = rest.split_once('-') else {
        return false;
    };
    start_str.trim().parse::<u64>().ok() == Some(expected_start)
}

fn build_r2_http_client(proxy: Option<&ProxyKey>) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    let user_agent = format!("CrossPaste-Desktop/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(value) = HeaderValue::from_str(&user_agent) {
        headers.insert(USER_AGENT, value);
    }
    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .tls_backend_rustls();
    if let Some(key) = proxy {
        let scheme = if key.is_socks { "socks5h" } else { "http" };
        let proxy_url = format!("{scheme}://{}:{}", key.host, key.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap as AxumHeaders, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, put};
    use crosspaste_crypto::cloud_envelope::compute_sha256_hex_and_size;
    use tokio::net::TcpListener;

    use super::*;

    struct MockR2 {
        stored: Mutex<Option<Vec<u8>>>,
        truncate_first_get_at: AtomicUsize,
        get_attempts: AtomicUsize,
        last_put_content_length: Mutex<Option<u64>>,
        fail_put_403: Mutex<bool>,
    }

    impl MockR2 {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                stored: Mutex::new(None),
                truncate_first_get_at: AtomicUsize::new(0),
                get_attempts: AtomicUsize::new(0),
                last_put_content_length: Mutex::new(None),
                fail_put_403: Mutex::new(false),
            })
        }
    }

    async fn handle_put(
        State(state): State<Arc<MockR2>>,
        headers: AxumHeaders,
        body: Bytes,
    ) -> Response {
        if *state.fail_put_403.lock().unwrap() {
            return (StatusCode::FORBIDDEN, "expired").into_response();
        }
        let cl = headers
            .get(axum::http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        *state.last_put_content_length.lock().unwrap() = cl;
        if cl != Some(body.len() as u64) {
            return (StatusCode::BAD_REQUEST, "content-length mismatch").into_response();
        }
        *state.stored.lock().unwrap() = Some(body.to_vec());
        StatusCode::OK.into_response()
    }

    async fn handle_get(State(state): State<Arc<MockR2>>, headers: AxumHeaders) -> Response {
        let attempt = state.get_attempts.fetch_add(1, Ordering::SeqCst);
        let Some(data) = state.stored.lock().unwrap().clone() else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let total = data.len();
        let truncate_at = state.truncate_first_get_at.load(Ordering::SeqCst);
        let range = headers
            .get(axum::http::header::RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.strip_prefix("bytes="))
            .and_then(|raw| raw.strip_suffix('-'))
            .and_then(|raw| raw.parse::<usize>().ok());

        if let Some(start) = range {
            if start >= total {
                return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            }
            let slice = data[start..].to_vec();
            let end = total - 1;
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header("content-range", format!("bytes {start}-{end}/{total}"))
                .header("content-length", slice.len())
                .body(Body::from(slice))
                .unwrap();
        }

        if attempt == 0 && truncate_at > 0 && truncate_at < total {
            // Simulate a mid-stream truncation after `truncate_at` bytes.
            let slice = data[..truncate_at].to_vec();
            return Response::builder()
                .status(StatusCode::OK)
                .body(Body::from(slice))
                .unwrap();
        }

        Response::builder()
            .status(StatusCode::OK)
            .header("content-length", total)
            .body(Body::from(data))
            .unwrap()
    }

    async fn spawn_mock_r2(state: Arc<MockR2>) -> String {
        let app = Router::new()
            .route("/blob", put(handle_put))
            .route("/blob", get(handle_get))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/blob")
    }

    #[tokio::test]
    async fn streaming_upload_and_range_resumed_download_verify_gcm_and_sha256() {
        let r2 = MockR2::new();
        let url = spawn_mock_r2(r2.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.bin");
        let dst_path = dir.path().join("dst.tmp");

        // 3 chunks of 64 KiB + 17 bytes tail.
        let chunk_size = 64 * 1024u32;
        let payload: Vec<u8> = (0..(3 * 64 * 1024 + 17)).map(|i| (i % 251) as u8).collect();
        fs::write(&src_path, &payload).unwrap();
        let (sha, size) = compute_sha256_hex_and_size(&mut File::open(&src_path).unwrap()).unwrap();
        let cipher_size = compute_encrypted_blob_size(size, chunk_size).unwrap();

        let client = HttpCloudBlobTransferClient::direct();
        let key = [0x5Au8; 32];
        let mut headers = HashMap::new();
        headers.insert(
            "Content-Type".to_owned(),
            "application/octet-stream".to_owned(),
        );
        headers.insert("Content-Length".to_owned(), cipher_size.to_string());
        let upload_target = CloudUploadTarget {
            idx: 0,
            method: "PUT".to_owned(),
            url: url.clone(),
            headers,
            expires_at: 9_999_999_999,
        };
        let last_progress = Arc::new(AtomicU64::new(0));
        let lp = last_progress.clone();
        let enc = match client
            .upload_encrypted_blob(CloudBlobUploadRequest {
                target: &upload_target,
                key: &key,
                account_id: "acc-1",
                item_id: "item-1",
                blob_idx: 0,
                source_path: &src_path,
                expected_plaintext_size: size,
                expected_plaintext_sha256: &sha,
                chunk_size,
                on_progress: Some(Arc::new(move |done, _| {
                    lp.store(done, Ordering::SeqCst);
                })),
            })
            .await
        {
            CloudResult::Ok(res) => res,
            other => panic!("expected Ok upload, got {other:?}"),
        };
        assert_eq!(enc.plaintext_bytes, size);
        assert_eq!(enc.ciphertext_bytes, cipher_size);
        assert_eq!(enc.plaintext_sha256_hex, sha);
        assert_eq!(last_progress.load(Ordering::SeqCst), size);
        assert_eq!(
            *r2.last_put_content_length.lock().unwrap(),
            Some(cipher_size)
        );

        // Truncate first GET mid-chunk 2 (after header + chunk 0 + chunk 1 + half chunk 2).
        let header_plus_two_chunks = 13 + 2 * (chunk_size as usize + 16);
        r2.truncate_first_get_at
            .store(header_plus_two_chunks + 1024, Ordering::SeqCst);

        let dl_target = CloudDownloadTarget {
            idx: 0,
            url: url.clone(),
            cipher_size: cipher_size as i64,
            expires_at: 9_999_999_999,
        };
        let saved_cp: Arc<Mutex<Option<CloudBlobDownloadCheckpoint>>> = Arc::new(Mutex::new(None));
        let cp_hook = saved_cp.clone();
        let first_attempt = client
            .download_decrypted_blob(CloudBlobDownloadRequest {
                target: &dl_target,
                key: &key,
                account_id: "acc-1",
                item_id: "item-1",
                blob_idx: 0,
                destination_temp_path: &dst_path,
                expected_plaintext_size: size,
                expected_plaintext_sha256: &sha,
                resume_checkpoint: None,
                on_chunk_verified: Some(Arc::new(move |cp| {
                    *cp_hook.lock().unwrap() = Some(cp);
                })),
                on_progress: None,
            })
            .await;
        match first_attempt {
            CloudResult::Failed(f) => {
                assert_eq!(f.code.as_deref(), Some(ERROR_STREAM_TRUNCATED));
                assert!(f.is_retryable());
            }
            other => panic!("expected truncated failure, got {other:?}"),
        }
        let cp = saved_cp.lock().unwrap().expect("checkpoint after 2 chunks");
        assert_eq!(cp.completed_chunks, 2);
        assert_eq!(cp.plaintext_bytes_written, 2 * u64::from(chunk_size));
        assert!(dst_path.exists());

        // Second attempt resumes from chunk 2 via HTTP 206 and succeeds with full SHA-256 verification.
        let resumed = match client
            .download_decrypted_blob(CloudBlobDownloadRequest {
                target: &dl_target,
                key: &key,
                account_id: "acc-1",
                item_id: "item-1",
                blob_idx: 0,
                destination_temp_path: &dst_path,
                expected_plaintext_size: size,
                expected_plaintext_sha256: &sha,
                resume_checkpoint: Some(cp),
                on_chunk_verified: None,
                on_progress: None,
            })
            .await
        {
            CloudResult::Ok(res) => res,
            other => panic!("expected Ok resumed download, got {other:?}"),
        };
        assert_eq!(resumed.plaintext_bytes, size);
        assert_eq!(resumed.plaintext_sha256_hex, sha);
        assert_eq!(fs::read(&dst_path).unwrap(), payload);
    }

    #[tokio::test]
    async fn tampered_ciphertext_is_rejected_and_wipes_temp_file() {
        let r2 = MockR2::new();
        let url = spawn_mock_r2(r2.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.bin");
        let dst_path = dir.path().join("dst.tmp");
        let payload = b"authentic bytes".to_vec();
        fs::write(&src_path, &payload).unwrap();
        let (sha, size) = compute_sha256_hex_and_size(&mut File::open(&src_path).unwrap()).unwrap();
        let cipher_size = compute_encrypted_blob_size(size, 4096).unwrap();

        let client = HttpCloudBlobTransferClient::direct();
        let key = [0x11u8; 32];
        let upload_target = CloudUploadTarget {
            idx: 0,
            method: "PUT".to_owned(),
            url: url.clone(),
            headers: HashMap::new(),
            expires_at: 9_999_999_999,
        };
        assert!(
            client
                .upload_encrypted_blob(CloudBlobUploadRequest {
                    target: &upload_target,
                    key: &key,
                    account_id: "acc-1",
                    item_id: "item-tamper",
                    blob_idx: 0,
                    source_path: &src_path,
                    expected_plaintext_size: size,
                    expected_plaintext_sha256: &sha,
                    chunk_size: 4096,
                    on_progress: None,
                })
                .await
                .is_ok()
        );

        // Flip one byte in stored R2 ciphertext.
        if let Some(bytes) = r2.stored.lock().unwrap().as_mut() {
            let last = bytes.len() - 1;
            bytes[last] ^= 0xFF;
        }

        let dl_target = CloudDownloadTarget {
            idx: 0,
            url,
            cipher_size: cipher_size as i64,
            expires_at: 9_999_999_999,
        };
        match client
            .download_decrypted_blob(CloudBlobDownloadRequest {
                target: &dl_target,
                key: &key,
                account_id: "acc-1",
                item_id: "item-tamper",
                blob_idx: 0,
                destination_temp_path: &dst_path,
                expected_plaintext_size: size,
                expected_plaintext_sha256: &sha,
                resume_checkpoint: None,
                on_chunk_verified: None,
                on_progress: None,
            })
            .await
        {
            CloudResult::Failed(f) => {
                assert_eq!(f.code.as_deref(), Some(ERROR_INTEGRITY_MISMATCH));
                assert!(!f.is_retryable());
            }
            other => panic!("expected integrity mismatch, got {other:?}"),
        }
        assert!(!dst_path.exists());
    }
}
