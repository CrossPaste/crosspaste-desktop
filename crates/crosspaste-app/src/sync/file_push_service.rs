//! Kotlin `FilePushService`: send existing files through a prepared HTTP push session.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::file_transfer_limits::{
    MAX_CHUNK_COUNT, MAX_CHUNK_SIZE, MAX_SESSION_TOKEN_LENGTH,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SourceIcon;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use futures_util::{StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::config::ConfigManager;
use crate::net::HostAndPort;
use crate::net::client_api::push::PushClientApi;
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::sync::files_index::{CHUNK_SIZE, FilesIndex, validate_file_transfer_metadata};
use crate::sync::progress::{PasteSyncProgressManager, ProgressGuard};

const MAX_COMPLETE_ROUNDS: usize = 2;
const MAX_IN_FLIGHT_CHUNKS: usize = 4;
const EXPLICIT_PULL_GRANTS_DIR: &str = "explicit-file-pull-grants";
const EXPLICIT_PULL_GRANT_TTL_MS: i64 = 30 * 60 * 1000;
const EXPLICIT_PULL_GRANT_REFRESH_THRESHOLD_MS: i64 = EXPLICIT_PULL_GRANT_TTL_MS / 2;

#[cfg(windows)]
fn is_transient_windows_fs_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
        || err.kind() == std::io::ErrorKind::PermissionDenied
}

fn read_grant_contents(path: &Path) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        for _ in 0..4 {
            match std::fs::read_to_string(path) {
                Ok(raw) => return Ok(raw),
                Err(err) if is_transient_windows_fs_error(&err) => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(err) => return Err(err),
            }
        }
        std::fs::read_to_string(path)
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string(path)
    }
}

/// Scope of a per-peer `/pull/file` grant recorded during push->pull fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplicitFilePullGrant {
    /// No active grant for `(peer, paste_id)`.
    None,
    /// Authorizes `/pull/file` for `peer`, while still enforcing live `sync.contentTypes` and
    /// `sync.fileSizeLimit` (used for MCP `sync_paste_to_device` and relayed remote pastes).
    PolicyBound,
    /// Authorizes `/pull/file` for `peer` AND overrides auto-sync content-type / file-size
    /// filters for explicit human UI/CLI manual sends of local non-MCP pastes.
    ManualOverride,
}

fn parse_grant_record(raw: &str) -> Option<(i64, bool)> {
    let trimmed = raw.trim();
    if let Some((ts, mode)) = trimmed.split_once(':') {
        let expires_at = ts.parse::<i64>().ok()?;
        let override_filters = match mode {
            "override" => true,
            "policy" => false,
            _ => return None,
        };
        Some((expires_at, override_filters))
    } else {
        // Legacy timestamp-only marker: preserve pull access without policy bypass.
        let expires_at = trimmed.parse::<i64>().ok()?;
        Some((expires_at, false))
    }
}

fn write_grant_atomically(
    dir: &Path,
    path: &Path,
    expires_at: i64,
    override_auto_sync_filters: bool,
) -> std::io::Result<()> {
    static WRITE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut temp = tempfile::Builder::new()
        .prefix("grant-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    let mode = if override_auto_sync_filters {
        "override"
    } else {
        "policy"
    };
    temp.write_all(format!("{expires_at}:{mode}").as_bytes())?;
    temp.flush()?;
    #[cfg(windows)]
    {
        let mut current = temp;
        for _ in 0..4 {
            match current.persist(path) {
                Ok(_) => return Ok(()),
                Err(err) if is_transient_windows_fs_error(&err.error) => {
                    current = err.file;
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(err) => return Err(err.error),
            }
        }
        current.persist(path).map(drop).map_err(|e| e.error)
    }
    #[cfg(not(windows))]
    {
        temp.persist(path).map(drop).map_err(|e| e.error)
    }
}

fn explicit_pull_grants_dir(paths: &UserDataPathProvider) -> PathBuf {
    paths
        .resolve(AppFileType::Temp)
        .join(EXPLICIT_PULL_GRANTS_DIR)
}

fn explicit_pull_grant_path(paths: &UserDataPathProvider, peer: &str, paste_id: i64) -> PathBuf {
    let peer_hash = Sha256::digest(peer.as_bytes());
    let mut hex = String::with_capacity(peer_hash.len() * 2);
    for byte in peer_hash {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    explicit_pull_grants_dir(paths).join(format!("{paste_id}-{hex}.grant"))
}

/// Records a short-lived per-peer pull grant with manual-override scope (for explicit human
/// UI/CLI manual sends of local non-MCP pastes).
#[cfg(test)]
pub(crate) fn grant_explicit_file_pull(
    paths: &UserDataPathProvider,
    peer: &str,
    paste_id: i64,
) -> std::io::Result<()> {
    grant_explicit_file_pull_with_policy(paths, peer, paste_id, true)
}

/// Records a short-lived per-peer pull grant so a file/image paste delivered via push->pull
/// fallback can be served over `/pull/file` to that target peer without exposing it to automatic
/// history pulls.
///
/// Only grants with `override_auto_sync_filters == true` permit `/pull/file` to bypass live
/// `sync.contentTypes` and `sync.fileSizeLimit` filters (and `/pull/file` additionally never
/// grants that override to `source == "MCP"` or remote pastes).
pub(crate) fn grant_explicit_file_pull_with_policy(
    paths: &UserDataPathProvider,
    peer: &str,
    paste_id: i64,
    override_auto_sync_filters: bool,
) -> std::io::Result<()> {
    if paste_id <= 0 || peer.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Invalid explicit file-pull grant target",
        ));
    }
    let dir = explicit_pull_grants_dir(paths);
    std::fs::create_dir_all(&dir)?;
    let now = now_epoch_millis();
    // Opportunistically prune expired grant markers so the temp subdirectory stays tidy.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("grant") {
                continue;
            }
            if let Ok(raw) = read_grant_contents(&path) {
                let expired =
                    parse_grant_record(&raw).is_none_or(|(expires_at, _)| now > expires_at);
                if expired {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    let expires_at = now.saturating_add(EXPLICIT_PULL_GRANT_TTL_MS);
    let target_path = explicit_pull_grant_path(paths, peer, paste_id);
    write_grant_atomically(&dir, &target_path, expires_at, override_auto_sync_filters)
}

/// Inspects whether `peer` holds an active explicit file-pull grant for `paste_id` (refreshing
/// the TTL while preserving its grant scope when less than half remains, and deleting expired
/// markers).
pub(crate) fn explicit_file_pull_grant(
    paths: &UserDataPathProvider,
    peer: &str,
    paste_id: i64,
) -> ExplicitFilePullGrant {
    if paste_id <= 0 || peer.is_empty() {
        return ExplicitFilePullGrant::None;
    }
    let path = explicit_pull_grant_path(paths, peer, paste_id);
    let Ok(raw) = read_grant_contents(&path) else {
        return ExplicitFilePullGrant::None;
    };
    let now = now_epoch_millis();
    let Some((expires_at, override_filters)) = parse_grant_record(&raw) else {
        let _ = std::fs::remove_file(&path);
        return ExplicitFilePullGrant::None;
    };
    if now > expires_at {
        let _ = std::fs::remove_file(&path);
        return ExplicitFilePullGrant::None;
    }
    if expires_at.saturating_sub(now) < EXPLICIT_PULL_GRANT_REFRESH_THRESHOLD_MS {
        let refreshed = now.saturating_add(EXPLICIT_PULL_GRANT_TTL_MS);
        let dir = explicit_pull_grants_dir(paths);
        let _ = write_grant_atomically(&dir, &path, refreshed, override_filters);
    }
    if override_filters {
        ExplicitFilePullGrant::ManualOverride
    } else {
        ExplicitFilePullGrant::PolicyBound
    }
}

#[cfg(test)]
pub(crate) fn is_explicit_file_pull_granted(
    paths: &UserDataPathProvider,
    peer: &str,
    paste_id: i64,
) -> bool {
    explicit_file_pull_grant(paths, peer, paste_id) != ExplicitFilePullGrant::None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSendOutcome {
    Pushed,
    PullAccepted,
}

pub struct FilePushService {
    client: PushClientApi,
    paths: Arc<UserDataPathProvider>,
    chunk_slots: Arc<Semaphore>,
    progress: Option<Arc<PasteSyncProgressManager>>,
    config_manager: Option<Arc<ConfigManager>>,
}

impl FilePushService {
    pub fn new(client: PushClientApi, paths: Arc<UserDataPathProvider>) -> Self {
        Self {
            client,
            paths,
            chunk_slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT_CHUNKS)),
            progress: None,
            config_manager: None,
        }
    }

    pub fn with_progress_manager(mut self, progress: Arc<PasteSyncProgressManager>) -> Self {
        self.progress = Some(progress);
        self
    }

    pub fn with_config_manager(mut self, config_manager: Arc<ConfigManager>) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    pub async fn push_files(
        &self,
        paste: PasteData,
        peer: &str,
        address: &HostAndPort,
    ) -> ClientApiResult<FileSendOutcome> {
        self.push_files_internal(paste, peer, address, &[], true)
            .await
    }

    pub async fn push_files_with_policy(
        &self,
        paste: PasteData,
        peer: &str,
        address: &HostAndPort,
        override_auto_sync_filters: bool,
    ) -> ClientApiResult<FileSendOutcome> {
        self.push_files_internal(paste, peer, address, &[], override_auto_sync_filters)
            .await
    }

    pub async fn push_files_with_seen(
        &self,
        paste: PasteData,
        peer: &str,
        address: &HostAndPort,
        seen: &[String],
    ) -> ClientApiResult<FileSendOutcome> {
        self.push_files_internal(paste, peer, address, seen, false)
            .await
    }

    async fn push_files_internal(
        &self,
        paste: PasteData,
        peer: &str,
        address: &HostAndPort,
        seen: &[String],
        override_auto_sync_filters: bool,
    ) -> ClientApiResult<FileSendOutcome> {
        if !paste.is_file_type() {
            return Err(ClientApiError::with_code(
                Code::PUSH_NOT_FILE_TYPE,
                "Expected a file or image paste",
            ));
        }
        let total_size = validate_file_transfer_metadata(&paste)
            .map_err(|error| local_error(Code::PUSH_PREPARE_FAIL, error))?;
        let session = match self
            .client
            .prepare_push_with_seen(&paste, peer, address, seen)
            .await
        {
            Ok(session) => session,
            Err(error)
                if error.error_code().is_some_and(|code| {
                    code == Code::NOT_FOUND_API.code() || code == Code::PUSH_SESSION_REJECTED.code()
                }) =>
            {
                // Verify that the sender can serve the same source through /pull/file and record a
                // scoped per-peer grant. Only explicit human UI/CLI manual sends of local non-MCP
                // pastes receive `override_auto_sync_filters`; MCP sends and relayed remote pastes
                // stay bound by live sync policy.
                let paths = self.paths.clone();
                let source = paste.clone();
                let target_peer = peer.to_owned();
                let grant_override = override_auto_sync_filters
                    && !source.remote
                    && source.source.as_deref() != Some("MCP");
                if !grant_override
                    && let Some(config_manager) = &self.config_manager
                    && !config_manager.current().sync.allows_paste(&source)
                {
                    return Err(ClientApiError::with_code(
                        Code::SYNC_NOT_ALLOW_SEND_BY_APP,
                        "Fallback file pull blocked by configured content type or file size policy",
                    ));
                }
                tokio::task::spawn_blocking(move || {
                    let index = FilesIndex::for_send(&source, &paths, CHUNK_SIZE, total_size)?;
                    grant_explicit_file_pull_with_policy(
                        &paths,
                        &target_peer,
                        source.id,
                        grant_override,
                    )?;
                    Ok::<_, std::io::Error>(index)
                })
                .await
                .map_err(|error| local_error(Code::PUSH_PREPARE_FAIL, error))?
                .map_err(|error| local_error(Code::PUSH_PREPARE_FAIL, error))?;
                self.client
                    .notify_file_pull_with_seen(&paste, peer, address, seen)
                    .await?;
                return Ok(FileSendOutcome::PullAccepted);
            }
            Err(error) => return Err(error),
        };
        validate_prepare(&session)?;

        let paste_id = paste.id;
        let paths = self.paths.clone();
        let chunk_size = session.chunk_size as usize;
        let source_icon = paste.source.as_deref().and_then(|source| {
            let icon = SourceIcon::new(&paths, &paste.app_instance_id, source)?;
            session.need_icon.then(|| (source.to_owned(), icon))
        });
        let index = tokio::task::spawn_blocking(move || {
            FilesIndex::for_send(&paste, &paths, chunk_size, total_size)
        })
        .await
        .map_err(|error| local_error(Code::PUSH_PREPARE_FAIL, error))?
        .map_err(|error| local_error(Code::PUSH_PREPARE_FAIL, error))?;
        if index.chunks.len() != session.chunk_count as usize {
            return Err(ClientApiError::with_code(
                Code::PUSH_CHUNK_COUNT_MISMATCH,
                "Peer chunk count does not match source files",
            ));
        }
        let progress = self
            .progress
            .as_ref()
            .map(|manager| manager.start(paste_id, session.chunk_count as usize));
        let index = Arc::new(index);
        let mut pending: Vec<_> = (0..session.chunk_count).collect();
        for _ in 0..MAX_COMPLETE_ROUNDS {
            self.upload_chunks(&index, &session, pending, peer, address, progress.as_ref())
                .await?;
            pending = self
                .client
                .complete_push(&session, peer, address)
                .await?
                .missing_chunks;
            validate_missing_chunks(&pending, session.chunk_count)?;
            if pending.is_empty() {
                drop(progress);
                if let Some((source, icon)) = source_icon {
                    // The CLI exits when this future returns. Await the bounded sidecar
                    // request while keeping its outcome separate from the completed file.
                    self.push_source_icon(&source, icon, peer, address).await;
                }
                return Ok(FileSendOutcome::Pushed);
            }
        }
        Err(ClientApiError::with_code(
            Code::PUSH_COMPLETE_FAIL,
            "Peer still reports missing chunks after retry",
        ))
    }

    async fn push_source_icon(
        &self,
        source: &str,
        icon: SourceIcon,
        peer: &str,
        address: &HostAndPort,
    ) {
        match tokio::task::spawn_blocking(move || icon.read()).await {
            Ok(Ok(bytes)) => {
                if let Err(error) = self.client.push_icon(source, bytes, peer, address).await {
                    tracing::debug!(peer, source, ?error, "Optional source icon upload failed");
                }
            }
            Ok(Err(error)) => tracing::debug!(peer, source, %error, "Source icon unavailable"),
            Err(error) => tracing::warn!(peer, source, %error, "Source icon read worker failed"),
        }
    }

    async fn upload_chunks(
        &self,
        files: &Arc<FilesIndex>,
        session: &PushPrepareResponse,
        chunks: Vec<i32>,
        peer: &str,
        address: &HostAndPort,
        progress: Option<&ProgressGuard>,
    ) -> ClientApiResult<()> {
        stream::iter(chunks)
            .map(|index| async move {
                let permit = Arc::new(
                    self.chunk_slots
                        .clone()
                        .acquire_owned()
                        .await
                        .expect("chunk semaphore stays open"),
                );
                let read_permit = permit.clone();
                let files = files.clone();
                let bytes = tokio::task::spawn_blocking(move || {
                    // Keep the slot until the blocking read ends even if the upload is cancelled.
                    let _permit = read_permit;
                    files.chunks[index as usize].read()
                })
                .await
                .map_err(|error| local_error(Code::PUSH_CHUNK_UPLOAD_FAIL, error))?
                .map_err(|error| local_error(Code::PUSH_CHUNK_UPLOAD_FAIL, error))?;
                let result = self
                    .client
                    .push_chunk(session, index, bytes, peer, address)
                    .await;
                drop(permit);
                if result.is_ok()
                    && let Some(progress) = progress
                {
                    progress.mark_step(index as usize);
                }
                result
            })
            .buffer_unordered(MAX_IN_FLIGHT_CHUNKS)
            // Fail fast and drop the other upload futures. The receiver expires the
            // unfinished session because this sender never requests completion.
            .try_for_each(|()| async { Ok(()) })
            .await
    }
}

fn validate_prepare(session: &PushPrepareResponse) -> ClientApiResult<()> {
    if session.paste_id <= 0
        || !(1..=MAX_CHUNK_COUNT as i32).contains(&session.chunk_count)
        || !(1..=MAX_CHUNK_SIZE).contains(&session.chunk_size)
        || session.session_token.is_empty()
        || session.session_token.len() > MAX_SESSION_TOKEN_LENGTH
        || session
            .session_token
            .bytes()
            .any(|byte| !byte.is_ascii_graphic())
    {
        return Err(ClientApiError::with_code(
            Code::PUSH_PREPARE_FAIL,
            "Peer returned invalid push session parameters",
        ));
    }
    Ok(())
}

fn validate_missing_chunks(chunks: &[i32], chunk_count: i32) -> ClientApiResult<()> {
    let mut seen = HashSet::new();
    if chunks.len() > chunk_count as usize
        || chunks
            .iter()
            .any(|&index| !(0..chunk_count).contains(&index) || !seen.insert(index))
    {
        return Err(ClientApiError::with_code(
            Code::PUSH_COMPLETE_FAIL,
            "Peer returned invalid missing chunk indexes",
        ));
    }
    Ok(())
}

fn local_error(code: Code, error: impl std::fmt::Display) -> ClientApiError {
    tracing::warn!(%error, "File push failed");
    ClientApiError::with_code(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::body::{Bytes, to_bytes};
    use axum::extract::Request;
    use axum::routing::post;
    use axum::{Json, Router};
    use crosspaste_core::dto::push::{
        FILE_PUSH_PATH, ICON_PUSH_PATH, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH,
        PushCompleteResponse, headers,
    };
    use crosspaste_core::paste::{FileInfoTree, PasteItem, PasteType, create};
    use tempfile::TempDir;

    use super::*;
    use crate::net::paste_client::{
        HEADER_APP_INSTANCE_ID, HEADER_TARGET_APP_INSTANCE_ID, PasteClient,
    };
    use crate::net::response::{fail_response, success_response};
    use crate::sync::test_support::{Device, LOOPBACK, serve};

    #[derive(Default)]
    struct Calls {
        uploads: Mutex<Vec<(i32, Vec<u8>)>>,
        prepares: AtomicUsize,
        completes: AtomicUsize,
    }

    fn source() -> (TempDir, Arc<UserDataPathProvider>, PasteData) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), b"abcdef").unwrap();
        let paths = Arc::new(UserDataPathProvider::new(dir.path().into()));
        let files = create::files(
            Vec::new(),
            Some(dir.path().to_str().unwrap().into()),
            vec!["file".into()],
            [(
                "file".into(),
                FileInfoTree::File {
                    size: 6,
                    hash: "file-hash".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let paste = PasteData {
            id: 12,
            app_instance_id: "sender".into(),
            paste_type: PasteType::FILE.code,
            size: 6,
            hash: files.hash.clone(),
            paste_appear_item: Some(PasteItem::Files(files)),
            ..Default::default()
        };
        (dir, paths, paste)
    }

    fn service(paths: Arc<UserDataPathProvider>, timeout: Duration) -> FilePushService {
        let sender = Device::new("sender");
        FilePushService::new(
            PushClientApi::new(
                Arc::new(PasteClient::new(sender.id().into(), sender.secure_store)),
                false,
            )
            .with_chunk_timeout(timeout),
            paths,
        )
    }

    fn session() -> PushPrepareResponse {
        PushPrepareResponse {
            paste_id: 99,
            chunk_count: 2,
            chunk_size: 3,
            session_token: "peer-token".into(),
            need_icon: true,
        }
    }

    #[tokio::test]
    async fn icon_upload_respects_file_completion_and_remains_optional_for_legacy_peers() {
        let (_dir, paths, mut paste) = source();
        paste.source = Some("editor".into());
        SourceIcon::new(&paths, &paste.app_instance_id, "editor")
            .unwrap()
            .store(b"icon")
            .unwrap();
        let service = service(paths, Duration::from_secs(3));
        for (need_icon, complete, route_present) in [
            (None, true, true),
            (Some(false), true, true),
            (Some(true), false, true),
            (Some(true), true, true),
            (Some(true), true, false),
        ] {
            let mut prepare = serde_json::to_value(session()).unwrap();
            if let Some(need) = need_icon {
                prepare["needIcon"] = need.into();
            } else {
                prepare.as_object_mut().unwrap().remove("needIcon");
            }
            let uploads = Arc::new(AtomicUsize::new(0));
            let mut router = Router::new()
                .route(
                    PUSH_PREPARE_PATH,
                    post(move || async move { Json(prepare) }),
                )
                .route(FILE_PUSH_PATH, post(|| async { success_response() }))
                .route(
                    PUSH_COMPLETE_PATH,
                    post(move || async move {
                        use axum::response::IntoResponse;
                        if complete {
                            Json(PushCompleteResponse {
                                missing_chunks: Vec::new(),
                            })
                            .into_response()
                        } else {
                            fail_response(Code::PUSH_COMPLETE_FAIL)
                        }
                    }),
                );
            if route_present {
                let count = uploads.clone();
                router = router.route(
                    ICON_PUSH_PATH,
                    post(move |request: Request| async move {
                        assert_eq!(request.uri().path(), "/sync/icon/push/editor");
                        assert_eq!(
                            to_bytes(request.into_body(), 4096).await.unwrap(),
                            b"icon"[..]
                        );
                        count.fetch_add(1, Ordering::Relaxed);
                        success_response()
                    }),
                );
            } else {
                let count = uploads.clone();
                router = router.fallback(move |request: Request| async move {
                    assert_eq!(request.uri().path(), "/sync/icon/push/editor");
                    count.fetch_add(1, Ordering::Relaxed);
                    axum::http::StatusCode::NOT_FOUND
                });
            }
            let server = serve(router).await;
            let result = service
                .push_files(
                    paste.clone(),
                    "receiver",
                    &HostAndPort::new(LOOPBACK, server.port),
                )
                .await;
            if complete {
                assert_eq!(result, Ok(FileSendOutcome::Pushed));
            } else {
                assert_eq!(
                    result.unwrap_err().error_code(),
                    Some(Code::PUSH_COMPLETE_FAIL.code())
                );
            }
            assert_eq!(
                uploads.load(Ordering::Relaxed),
                usize::from(need_icon == Some(true) && complete)
            );
        }
    }

    #[tokio::test]
    async fn only_explicit_prepare_refusals_fall_back_to_a_pull_notification() {
        let (_dir, paths, paste) = source();
        let service = service(paths.clone(), Duration::from_millis(100));
        for code in [
            Code::NOT_FOUND_API,
            Code::PUSH_SESSION_REJECTED,
            Code::DECRYPT_FAIL,
            Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER,
        ] {
            let notifications = Arc::new(AtomicUsize::new(0));
            let count = notifications.clone();
            let server = serve(Router::new().route(
                "/sync/paste",
                post(move |request: Request| {
                    let count = count.clone();
                    async move {
                        if request.headers().contains_key(headers::SYNC_MODE) {
                            return fail_response(code);
                        }
                        let body = to_bytes(request.into_body(), 4096).await.unwrap();
                        assert_eq!(serde_json::from_slice::<PasteData>(&body).unwrap().id, 12);
                        count.fetch_add(1, Ordering::Relaxed);
                        success_response()
                    }
                }),
            ))
            .await;
            let _ = fs::remove_dir_all(explicit_pull_grants_dir(&paths));
            let result = service
                .push_files(
                    paste.clone(),
                    "receiver",
                    &HostAndPort::new(LOOPBACK, server.port),
                )
                .await;
            if matches!(code, Code::NOT_FOUND_API | Code::PUSH_SESSION_REJECTED) {
                assert_eq!(result, Ok(FileSendOutcome::PullAccepted));
                assert_eq!(notifications.load(Ordering::Relaxed), 1);
                assert!(is_explicit_file_pull_granted(&paths, "receiver", paste.id));
            } else {
                assert_eq!(result.unwrap_err().error_code(), Some(code.code()));
                assert_eq!(notifications.load(Ordering::Relaxed), 0);
                assert!(!is_explicit_file_pull_granted(&paths, "receiver", paste.id));
            }
        }
        let state = Arc::new(AtomicUsize::new(0));
        let calls = state.clone();
        let server = serve(
            Router::new()
                .route(
                    "/sync/paste",
                    post(move |request: Request| {
                        assert!(request.headers().contains_key(headers::SYNC_MODE));
                        calls.fetch_add(1, Ordering::Relaxed);
                        async { Json(session()) }
                    }),
                )
                .route(
                    FILE_PUSH_PATH,
                    post(|| async { fail_response(Code::PUSH_SESSION_REJECTED) }),
                ),
        )
        .await;
        let error = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, server.port))
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), Some(Code::PUSH_SESSION_REJECTED.code()));
        assert_eq!(state.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn policy_bound_fallback_checks_live_sync_policy_before_notifying_peer() {
        let (_dir, paths, mut paste) = source();
        let cfg_dir = tempfile::tempdir().unwrap();
        let mut initial_cfg = crate::config::AppConfig::default();
        initial_cfg.sync.content_types.file = false;
        let config_manager = Arc::new(ConfigManager::for_user_dir(cfg_dir.path(), initial_cfg));
        let service = service(paths.clone(), Duration::from_millis(200))
            .with_config_manager(config_manager.clone());

        let notifications = Arc::new(AtomicUsize::new(0));
        let count = notifications.clone();
        let server = serve(Router::new().route(
            "/sync/paste",
            post(move |request: Request| {
                let count = count.clone();
                async move {
                    if request.headers().contains_key(headers::SYNC_MODE) {
                        return fail_response(Code::PUSH_SESSION_REJECTED);
                    }
                    count.fetch_add(1, Ordering::Relaxed);
                    success_response()
                }
            }),
        ))
        .await;
        let addr = HostAndPort::new(LOOPBACK, server.port);

        // 1. Human manual send of an MCP-sourced file cannot receive a ManualOverride pull grant;
        //    when live policy blocks files, fallback must fail directly instead of reporting
        //    PullAccepted while `/pull/file` would reject every chunk.
        paste.source = Some("MCP".into());
        let err = service
            .push_files(paste.clone(), "receiver", &addr)
            .await
            .unwrap_err();
        assert_eq!(
            err.error_code(),
            Some(Code::SYNC_NOT_ALLOW_SEND_BY_APP.code())
        );
        assert_eq!(notifications.load(Ordering::Relaxed), 0);
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", paste.id),
            ExplicitFilePullGrant::None
        );

        // 2. Non-override (`override_auto_sync_filters = false`) fallback on a regular file also
        //    fails before creating a grant or notifying the peer when live policy blocks it.
        paste.source = Some("Finder".into());
        let err = service
            .push_files_with_policy(paste.clone(), "receiver", &addr, false)
            .await
            .unwrap_err();
        assert_eq!(
            err.error_code(),
            Some(Code::SYNC_NOT_ALLOW_SEND_BY_APP.code())
        );
        assert_eq!(notifications.load(Ordering::Relaxed), 0);
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", paste.id),
            ExplicitFilePullGrant::None
        );

        // 3. Human manual send of a regular non-MCP file still falls back with ManualOverride.
        assert_eq!(
            service.push_files(paste.clone(), "receiver", &addr).await,
            Ok(FileSendOutcome::PullAccepted)
        );
        assert_eq!(notifications.load(Ordering::Relaxed), 1);
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", paste.id),
            ExplicitFilePullGrant::ManualOverride
        );

        // 4. Once live policy allows files, fallback on an MCP-sourced file succeeds with a
        //    PolicyBound grant.
        config_manager
            .update(|cfg| cfg.sync.content_types.file = true)
            .unwrap();
        paste.source = Some("MCP".into());
        assert_eq!(
            service.push_files(paste.clone(), "receiver", &addr).await,
            Ok(FileSendOutcome::PullAccepted)
        );
        assert_eq!(notifications.load(Ordering::Relaxed), 2);
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", paste.id),
            ExplicitFilePullGrant::PolicyBound
        );
    }

    fn routes(
        calls: Arc<Calls>,
        session: PushPrepareResponse,
        missing: Vec<Vec<i32>>,
        delay: Duration,
    ) -> Router {
        let prepare_calls = calls.clone();
        let upload_calls = calls.clone();
        Router::new()
            .route(
                "/sync/paste",
                post(move |request: Request| {
                    let session = session.clone();
                    let calls = prepare_calls.clone();
                    async move {
                        assert_eq!(request.headers()[headers::SYNC_MODE], "push");
                        assert_eq!(request.headers()[HEADER_APP_INSTANCE_ID], "sender");
                        assert_eq!(request.headers()[HEADER_TARGET_APP_INSTANCE_ID], "receiver");
                        let paste: PasteData = serde_json::from_slice(
                            &to_bytes(request.into_body(), 4096).await.unwrap(),
                        )
                        .unwrap();
                        assert_eq!(paste.id, 12);
                        calls.prepares.fetch_add(1, Ordering::Relaxed);
                        Json(session)
                    }
                }),
            )
            .route(
                FILE_PUSH_PATH,
                post(move |request: Request| {
                    let calls = upload_calls.clone();
                    async move {
                        assert_eq!(request.headers()[headers::PASTE_ID], "99");
                        assert_eq!(request.headers()[headers::SESSION_TOKEN], "peer-token");
                        assert_eq!(
                            request.headers()["content-type"],
                            "application/octet-stream"
                        );
                        let index = request.headers()[headers::CHUNK_INDEX]
                            .to_str()
                            .unwrap()
                            .parse()
                            .unwrap();
                        let bytes: Bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                        calls.uploads.lock().unwrap().push((index, bytes.to_vec()));
                        tokio::time::sleep(delay).await;
                        success_response()
                    }
                }),
            )
            .route(
                PUSH_COMPLETE_PATH,
                post(move |request: Request| {
                    let calls = calls.clone();
                    let missing = missing.clone();
                    async move {
                        assert_eq!(request.headers()[headers::PASTE_ID], "99");
                        assert_eq!(request.headers()[headers::SESSION_TOKEN], "peer-token");
                        let round = calls.completes.fetch_add(1, Ordering::Relaxed);
                        Json(PushCompleteResponse {
                            missing_chunks: missing[round].clone(),
                        })
                    }
                }),
            )
    }

    #[tokio::test]
    async fn retries_only_missing_chunks_and_stops_after_two_rounds() {
        let (_dir, paths, paste) = source();
        let service = service(paths, Duration::from_secs(3));
        for still_missing in [false, true] {
            let calls = Arc::new(Calls::default());
            let second = if still_missing { vec![1] } else { Vec::new() };
            let server = serve(routes(
                calls.clone(),
                session(),
                vec![vec![1], second],
                Duration::ZERO,
            ))
            .await;
            let result = service
                .push_files(
                    paste.clone(),
                    "receiver",
                    &HostAndPort::new(LOOPBACK, server.port),
                )
                .await;
            if still_missing {
                assert_eq!(
                    result.unwrap_err().error_code(),
                    Some(Code::PUSH_COMPLETE_FAIL.code())
                );
            } else {
                result.unwrap();
            }
            let mut uploads = calls.uploads.lock().unwrap().clone();
            uploads[..2].sort_unstable_by_key(|(index, _)| *index);
            assert_eq!(
                uploads,
                [
                    (0, b"abc".to_vec()),
                    (1, b"def".to_vec()),
                    (1, b"def".to_vec())
                ]
            );
            assert_eq!(calls.prepares.load(Ordering::Relaxed), 1);
            assert_eq!(calls.completes.load(Ordering::Relaxed), 2);
        }
    }

    #[tokio::test]
    async fn invalid_peer_metadata_stops_without_an_extra_upload() {
        let (_dir, paths, paste) = source();
        let service = service(paths, Duration::from_secs(3));
        for bad in [
            PushPrepareResponse {
                chunk_size: 0,
                ..session()
            },
            PushPrepareResponse {
                chunk_count: 0,
                ..session()
            },
            PushPrepareResponse {
                session_token: "bad\nheader".into(),
                ..session()
            },
            PushPrepareResponse {
                chunk_count: 3,
                ..session()
            },
        ] {
            let expected = if bad.chunk_count == 3 {
                Code::PUSH_CHUNK_COUNT_MISMATCH
            } else {
                Code::PUSH_PREPARE_FAIL
            };
            let calls = Arc::new(Calls::default());
            let server = serve(routes(calls.clone(), bad, Vec::new(), Duration::ZERO)).await;
            let error = service
                .push_files(
                    paste.clone(),
                    "receiver",
                    &HostAndPort::new(LOOPBACK, server.port),
                )
                .await
                .unwrap_err();
            assert_eq!(error.error_code(), Some(expected.code()));
            assert!(calls.uploads.lock().unwrap().is_empty());
        }
        for invalid_indexes in [vec![2], vec![-1], vec![1, 1]] {
            let calls = Arc::new(Calls::default());
            let server = serve(routes(
                calls.clone(),
                session(),
                vec![invalid_indexes],
                Duration::ZERO,
            ))
            .await;
            let error = service
                .push_files(
                    paste.clone(),
                    "receiver",
                    &HostAndPort::new(LOOPBACK, server.port),
                )
                .await
                .unwrap_err();
            assert_eq!(error.error_code(), Some(Code::PUSH_COMPLETE_FAIL.code()));
            assert_eq!(calls.uploads.lock().unwrap().len(), 2);
            assert_eq!(calls.completes.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn rejects_an_index_that_would_exceed_the_chunk_limit_before_uploading() {
        let (dir, paths, mut paste) = source();
        let size = MAX_CHUNK_COUNT + 1;
        fs::write(dir.path().join("file"), vec![0; size]).unwrap();
        let files = create::files(
            Vec::new(),
            Some(dir.path().to_str().unwrap().into()),
            vec!["file".into()],
            [(
                "file".into(),
                FileInfoTree::File {
                    size: size as i64,
                    hash: "large-index".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        paste.size = files.size;
        paste.hash.clone_from(&files.hash);
        paste.paste_appear_item = Some(PasteItem::Files(files));
        let service = service(paths, Duration::from_secs(3));
        let calls = Arc::new(Calls::default());
        let server = serve(routes(
            calls.clone(),
            PushPrepareResponse {
                chunk_size: 1,
                chunk_count: MAX_CHUNK_COUNT as i32,
                ..session()
            },
            Vec::new(),
            Duration::ZERO,
        ))
        .await;

        let error = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, server.port))
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), Some(Code::PUSH_PREPARE_FAIL.code()));
        assert_eq!(calls.prepares.load(Ordering::Relaxed), 1);
        assert!(calls.uploads.lock().unwrap().is_empty());
        assert_eq!(calls.completes.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn preserves_a_chunk_error_code_without_requesting_completion() {
        let (_dir, paths, paste) = source();
        let service = service(paths, Duration::from_secs(3));
        let completes = Arc::new(AtomicUsize::new(0));
        let completed = completes.clone();
        let server = serve(
            Router::new()
                .route("/sync/paste", post(|| async { Json(session()) }))
                .route(
                    FILE_PUSH_PATH,
                    post(|| async { fail_response(Code::OUT_RANGE_CHUNK_INDEX) }),
                )
                .route(
                    PUSH_COMPLETE_PATH,
                    post(move || async move {
                        completed.fetch_add(1, Ordering::Relaxed);
                        Json(PushCompleteResponse {
                            missing_chunks: Vec::new(),
                        })
                    }),
                ),
        )
        .await;

        let error = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, server.port))
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), Some(Code::OUT_RANGE_CHUNK_INDEX.code()));
        assert_eq!(completes.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn missing_file_timeout_and_peer_refusal_are_reported() {
        let (dir, paths, paste) = source();
        let service = service(paths, Duration::from_millis(100));
        let calls = Arc::new(Calls::default());
        let server = serve(routes(
            calls.clone(),
            session(),
            Vec::new(),
            Duration::from_secs(1),
        ))
        .await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        assert_eq!(
            service
                .push_files(paste.clone(), "receiver", &address)
                .await,
            Err(ClientApiError::RequestTimeout)
        );
        assert_eq!(calls.completes.load(Ordering::Relaxed), 0);
        fs::remove_file(dir.path().join("file")).unwrap();
        let uploads = calls.uploads.lock().unwrap().len();
        let error = service
            .push_files(paste.clone(), "receiver", &address)
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), Some(Code::PUSH_PREPARE_FAIL.code()));
        assert_eq!(calls.uploads.lock().unwrap().len(), uploads);

        let server = serve(Router::new().route(
            "/sync/paste",
            post(|| async { fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER) }),
        ))
        .await;
        let error = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, server.port))
            .await
            .unwrap_err();
        assert_eq!(
            error.error_code(),
            Some(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code())
        );
    }

    #[tokio::test]
    async fn a_redirect_cannot_forward_a_chunk_or_its_token_to_another_server() {
        use axum::response::Redirect;

        let (_dir, paths, paste) = source();
        let service = service(paths, Duration::from_secs(3));
        let forwarded = Arc::new(AtomicUsize::new(0));
        let counter = forwarded.clone();
        let other = serve(Router::new().route(
            FILE_PUSH_PATH,
            post(move || {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::Relaxed);
                    success_response()
                }
            }),
        ))
        .await;
        let destination = format!("http://{LOOPBACK}:{}{FILE_PUSH_PATH}", other.port);
        let peer = serve(
            Router::new()
                .route("/sync/paste", post(|| async { Json(session()) }))
                .route(
                    FILE_PUSH_PATH,
                    post(move || {
                        let destination = destination.clone();
                        async move { Redirect::temporary(&destination) }
                    }),
                ),
        )
        .await;
        assert!(
            service
                .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, peer.port))
                .await
                .is_err()
        );
        assert_eq!(forwarded.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn mcp_pull_fallback_propagates_grant_write_failure_without_notifying_peer() {
        let (_dir, paths, mut paste) = source();
        paste.source = Some("MCP".into());
        // Occupy the grants directory path with a regular file so `create_dir_all` fails.
        let temp_dir = paths.resolve(AppFileType::Temp);
        fs::create_dir_all(&temp_dir).unwrap();
        fs::write(explicit_pull_grants_dir(&paths), b"blocker").unwrap();

        let sync_paste_calls = Arc::new(AtomicUsize::new(0));
        let counter = sync_paste_calls.clone();
        let peer = serve(Router::new().route(
            "/sync/paste",
            post(move || {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::Relaxed);
                    fail_response(Code::PUSH_SESSION_REJECTED)
                }
            }),
        ))
        .await;
        let service = service(paths, Duration::from_secs(3));
        let error = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, peer.port))
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), Some(Code::PUSH_PREPARE_FAIL.code()));
        // Only the initial prepare_push request ran; notify_file_pull was never sent.
        assert_eq!(sync_paste_calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn push_files_reports_progress_and_clears_when_finished() {
        let (_dir, paths, paste) = source();
        let progress = Arc::new(PasteSyncProgressManager::new());
        let mut rx = progress.subscribe();
        let service =
            service(paths, Duration::from_secs(3)).with_progress_manager(progress.clone());
        let calls = Arc::new(Calls::default());
        let server = serve(routes(calls, session(), vec![Vec::new()], Duration::ZERO)).await;

        let observer = tokio::spawn(async move {
            let mut seen = Vec::new();
            while rx.changed().await.is_ok() {
                seen.push(rx.borrow().as_ref().clone());
            }
            seen
        });

        let outcome = service
            .push_files(paste, "receiver", &HostAndPort::new(LOOPBACK, server.port))
            .await
            .unwrap();
        assert_eq!(outcome, FileSendOutcome::Pushed);
        assert!(progress.snapshot().is_empty());

        drop(service);
        drop(progress);
        let seen = observer.await.unwrap();
        assert!(
            seen.iter()
                .any(|entries| entries.iter().any(|entry| entry.paste_id == 12)),
            "expected at least one in-flight progress update for paste 12, saw {seen:?}"
        );
        assert!(seen.last().is_some_and(Vec::is_empty));
    }

    #[test]
    fn explicit_file_pull_grant_survives_concurrent_checks_and_refreshes() {
        use std::sync::Barrier;

        let dir = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let grants_dir = explicit_pull_grants_dir(&paths);
        fs::create_dir_all(&grants_dir).unwrap();
        let grant_path = explicit_pull_grant_path(&paths, "receiver", 42);

        // 1. A fresh grant with >= half TTL remaining is not rewritten on check.
        let fresh_expiry = now_epoch_millis() + EXPLICIT_PULL_GRANT_TTL_MS - 1_000;
        write_grant_atomically(&grants_dir, &grant_path, fresh_expiry, false).unwrap();
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", 42),
            ExplicitFilePullGrant::PolicyBound
        );
        assert_eq!(
            parse_grant_record(&fs::read_to_string(&grant_path).unwrap()),
            Some((fresh_expiry, false))
        );

        // 2. A grant with < half TTL remaining refreshes atomically while preserving its scope.
        let near_expiry = now_epoch_millis() + 60_000;
        write_grant_atomically(&grants_dir, &grant_path, near_expiry, false).unwrap();
        assert_eq!(
            explicit_file_pull_grant(&paths, "receiver", 42),
            ExplicitFilePullGrant::PolicyBound
        );
        let (refreshed, refreshed_override) =
            parse_grant_record(&fs::read_to_string(&grant_path).unwrap()).unwrap();
        assert!(!refreshed_override);
        assert!(refreshed >= now_epoch_millis() + EXPLICIT_PULL_GRANT_REFRESH_THRESHOLD_MS);

        // 3. Concurrent chunk checks, TTL refreshes, and explicit re-grants must never observe a
        //    truncated grant or delete an active marker.
        let barrier = Arc::new(Barrier::new(6));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let paths = paths.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    assert!(is_explicit_file_pull_granted(&paths, "receiver", 42));
                }
            }));
        }
        // Writer 1 repeatedly re-grants (which also runs the pruning loop).
        {
            let paths = paths.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    grant_explicit_file_pull(&paths, "receiver", 42).unwrap();
                }
            }));
        }
        // Writer 2 repeatedly resets expiry below half-TTL to force concurrent reader refreshes.
        {
            let grants_dir = grants_dir.clone();
            let grant_path = grant_path.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    let soon = now_epoch_millis() + 60_000;
                    write_grant_atomically(&grants_dir, &grant_path, soon, true).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert!(is_explicit_file_pull_granted(&paths, "receiver", 42));
        let leftover_tmps: Vec<_> = fs::read_dir(&grants_dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "leftover tmp files: {leftover_tmps:?}"
        );
    }
}
