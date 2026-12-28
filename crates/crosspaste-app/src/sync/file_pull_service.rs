//! Downloads files announced live or in a history batch.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::codec;
use crosspaste_core::dto::pull::{PullFileRequest, WsPullFileRequest};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::net::ws::{WS_MAX_FRAME_SIZE, message_type};
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem};
use crosspaste_storage::paste::files::ExternalReceiveKind;
use crosspaste_storage::paste::{CompleteFileReceiveOutcome, FileReceivePrepare, SqlPasteDao};
use futures_util::{StreamExt, stream};
use tokio::runtime::Handle;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::concurrency::lock;
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::ws::WsSessionManager;
use crate::sync::file_receive_destination::{FileReceiveDestination, discard_file_receive};
use crate::sync::files_index::FilesIndex;
use crate::sync::progress::{PasteSyncProgressManager, ProgressGuard};
use crate::sync::remote_paste_ingest::{RemoteIngestDecision, RemoteOrigin, RemotePasteIngest};

const MAX_DOWNLOADS: usize = 4;
const CHUNKS_PER_DOWNLOAD: usize = 4;
/// Kotlin `WsPendingRequests.DEFAULT_TIMEOUT_MS`.
const WS_FILE_TIMEOUT: Duration = Duration::from_secs(30);

/// Where a download's bytes come from.
pub(super) enum FileSource {
    /// Kotlin `pullFilesViaHttp`: the peer's file route, chunk by chunk.
    Http {
        client: Arc<PullClientApi>,
        address: HostAndPort,
    },
    /// Kotlin `pullFilesViaWs`: whole files over the peer's WebSocket session, for browser
    /// extensions, which have no HTTP server. `files` are resolved by [`whole_files`] from
    /// the paste as the sender described it, before the receive binds and renames anything.
    WebSocket {
        sessions: Arc<WsSessionManager>,
        files: Vec<WholeFile>,
    },
}

/// One file requested whole, with what its bytes must match.
pub(super) struct WholeFile {
    request: WsPullFileRequest,
    size: u64,
    hash: String,
}

/// The whole-file requests for `paste`, in index order. Kotlin looks the file up by its
/// item's hash and its name, and checks the bytes against the file's size and hash. The
/// extension answers in a single frame, so a larger file would close the session.
pub(super) fn whole_files(paste: &PasteData) -> Result<Vec<WholeFile>, &'static str> {
    let mut files = Vec::new();
    for item in paste.appear_items() {
        let (PasteItem::Files(item) | PasteItem::Images(item)) = item else {
            continue;
        };
        if item.hash.is_empty() {
            return Err("file item has no hash");
        }
        for path in &item.relative_path_list {
            // Both separators, as in `validate_file_transfer_metadata` and the receive binding.
            let name = path
                .rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.is_empty())
                .ok_or("file has no name")?;
            let Some(FileInfoTree::File { size, hash }) = item.file_info_tree_map.get(name) else {
                return Err("only single files can be pulled whole");
            };
            let size = u64::try_from(*size).map_err(|_| "file has a negative size")?;
            if size > WS_MAX_FRAME_SIZE as u64 {
                return Err("file exceeds a single WebSocket frame");
            }
            files.push(WholeFile {
                request: WsPullFileRequest::Whole {
                    id: 0,
                    hash: item.hash.clone(),
                    file_name: name.to_owned(),
                    relative_path: None,
                },
                size,
                hash: hash.clone(),
            });
        }
    }
    if files.is_empty() {
        return Err("paste has no files");
    }
    Ok(files)
}

pub(super) struct FilePullService {
    cleanup: Arc<PullCleanup>,
    slots: Arc<Semaphore>,
    destination: FileReceiveDestination,
    progress: std::sync::OnceLock<Arc<PasteSyncProgressManager>>,
}

impl FilePullService {
    pub(super) fn new(dao: Arc<SqlPasteDao>, destination: FileReceiveDestination) -> Self {
        Self {
            cleanup: Arc::new(PullCleanup {
                dao,
                pending: Mutex::default(),
            }),
            slots: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
            destination,
            progress: std::sync::OnceLock::new(),
        }
    }

    pub(super) fn retry_cleanup(&self, peer: &str) {
        self.cleanup.retry(peer);
    }

    pub(super) fn attach_config_manager(&self, manager: &Arc<crate::config::ConfigManager>) {
        self.destination.attach_config_manager(manager);
    }

    pub(super) fn attach_progress_manager(&self, manager: &Arc<PasteSyncProgressManager>) {
        let _ = self.progress.set(manager.clone());
    }

    #[cfg(test)]
    pub(super) async fn download(
        &self,
        source: &FileSource,
        paste: PasteData,
        guard: Arc<OwnedMutexGuard<()>>,
    ) -> Result<Option<PasteData>, String> {
        let origin = RemoteOrigin::lan(paste.app_instance_id.clone(), None);
        self.download_with_ingest(source, paste, guard, &origin, None)
            .await
    }

    pub(super) async fn download_with_ingest(
        &self,
        source: &FileSource,
        paste: PasteData,
        guard: Arc<OwnedMutexGuard<()>>,
        origin: &RemoteOrigin,
        remote_ingest: Option<&Arc<RemotePasteIngest>>,
    ) -> Result<Option<PasteData>, String> {
        let Some(download) = self
            .claim(paste, Some(guard))
            .await
            .map_err(|code| code.name().to_owned())?
        else {
            return Ok(None);
        };
        self.download_claimed_with_ingest(source, download, origin, remote_ingest)
            .await
    }

    pub(super) async fn claim_live(
        &self,
        paste: PasteData,
    ) -> Result<Option<ClaimedDownload>, Code> {
        self.claim(paste, None).await
    }

    async fn claim(
        &self,
        mut paste: PasteData,
        guard: Option<Arc<OwnedMutexGuard<()>>>,
    ) -> Result<Option<ClaimedDownload>, Code> {
        let cleanup = self.cleanup.clone();
        let runtime = Handle::current();
        let remote_id = paste.id;
        tokio::task::spawn_blocking(move || {
            let failed = |error| {
                tracing::warn!(remote_id, %error, "Failed to claim file pull");
                Code::SYNC_PASTE_ERROR
            };
            if guard.is_none() {
                cleanup.retry(&paste.app_instance_id);
                match cleanup
                    .dao
                    .prepare_live_file_pull(&mut paste)
                    .map_err(failed)?
                {
                    FileReceivePrepare::Prepared { .. } => {}
                    FileReceivePrepare::AlreadyReceiving | FileReceivePrepare::NoPendingReceipt => {
                        return Ok(None);
                    }
                    FileReceivePrepare::UnknownPeer => {
                        return Err(Code::NOT_FOUND_APP_INSTANCE_ID);
                    }
                    FileReceivePrepare::ReceiveDisabled => {
                        return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
                    }
                }
            } else if !cleanup.dao.prepare_file_pull(&mut paste).map_err(failed)? {
                return Ok(None);
            }
            let landing = Landing {
                id: paste.id,
                paste_uuid: paste.paste_uuid.clone(),
                peer: paste.app_instance_id.clone(),
                cleanup,
                runtime,
                directories: Vec::new(),
                remote_ingest: None,
                suppressed: false,
                permits: Some(Permits {
                    _guard: guard,
                    slot: None,
                }),
            };
            Ok(Some(ClaimedDownload {
                landing,
                paste,
                remote_id,
            }))
        })
        .await
        .map_err(|error| {
            tracing::warn!(remote_id, %error, "File pull claim worker failed");
            Code::SYNC_PASTE_ERROR
        })?
    }

    #[cfg(test)]
    pub(super) async fn download_claimed(
        &self,
        source: &FileSource,
        claimed: ClaimedDownload,
    ) -> Result<Option<PasteData>, String> {
        let origin = RemoteOrigin::lan(claimed.paste.app_instance_id.clone(), None);
        self.download_claimed_with_ingest(source, claimed, &origin, None)
            .await
    }

    pub(super) async fn download_claimed_with_ingest(
        &self,
        source: &FileSource,
        claimed: ClaimedDownload,
        origin: &RemoteOrigin,
        remote_ingest: Option<&Arc<RemotePasteIngest>>,
    ) -> Result<Option<PasteData>, String> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .expect("download slots stay open");
        let ClaimedDownload {
            mut landing,
            mut paste,
            remote_id,
        } = claimed;
        let peer = paste.app_instance_id.clone();
        landing.remote_ingest = remote_ingest.cloned();
        landing.permits.as_mut().expect("claimed file pull").slot = Some(slot);
        let destination = self.destination.clone();
        let download = tokio::task::spawn_blocking(move || {
            let dao = &landing.cleanup.dao;
            let files = FilesIndex::prepare_with_destination(
                &destination,
                &mut paste,
                dao,
                ExternalReceiveKind::Pull,
                &mut landing.directories,
            );
            let files = match files {
                Ok(files) => files,
                Err(error) => {
                    landing.discard();
                    return Err(describe(error));
                }
            };
            Ok(Download {
                landing,
                paste,
                files,
                progress: None,
            })
        })
        .await
        .map_err(describe)??;

        let progress_manager = self.progress.get();
        let mut download = match source {
            FileSource::Http { client, address } => {
                pull_chunks(
                    client,
                    address,
                    &peer,
                    remote_id,
                    download,
                    progress_manager,
                )
                .await?
            }
            FileSource::WebSocket { sessions, files } => {
                pull_whole_files(sessions, &peer, files, download, progress_manager).await?
            }
        };
        let origin = origin.clone();
        let remote_ingest = remote_ingest.cloned();
        tokio::task::spawn_blocking(move || {
            let active_account = remote_ingest
                .as_ref()
                .and_then(|ingest| ingest.active_account_id());
            if let Some(ingest) = remote_ingest
                && matches!(
                    ingest.check_before_file_finalize(download.paste.id, &origin),
                    RemoteIngestDecision::Suppress(_)
                )
            {
                let mut suppressed = download.paste.clone();
                suppressed.id = remote_id;
                download.landing.suppressed = true;
                download.landing.discard();
                let _ = download
                    .landing
                    .cleanup
                    .dao
                    .receive_live_paste(&suppressed, false);
                return Ok(None);
            }
            match download
                .files
                .sync_files(&download.landing.directories)
                .map_err(describe)
                .and_then(|()| {
                    download
                        .landing
                        .cleanup
                        .dao
                        .complete_file_pull_with_account(
                            &download.paste,
                            remote_id,
                            active_account.as_deref(),
                        )
                        .map_err(describe)
                }) {
                Ok(CompleteFileReceiveOutcome::Committed) => {
                    download.landing.permits.take();
                    Ok(Some(download.paste))
                }
                Ok(
                    CompleteFileReceiveOutcome::Suppressed(_)
                    | CompleteFileReceiveOutcome::NotFoundOrStale,
                ) => {
                    download.landing.suppressed = true;
                    download.landing.discard();
                    Ok(None)
                }
                Err(error) => {
                    download.landing.discard();
                    Err(error)
                }
            }
        })
        .await
        .map_err(describe)?
    }
}

/// Fetches every chunk, writing each as it arrives. On failure the landing is discarded.
async fn pull_chunks(
    client: &PullClientApi,
    address: &HostAndPort,
    peer: &str,
    remote_id: i64,
    mut download: Download,
    progress_manager: Option<&Arc<PasteSyncProgressManager>>,
) -> Result<Download, String> {
    let sizes: Vec<_> = download
        .files
        .chunks
        .iter()
        .map(|chunk| chunk.size)
        .collect();
    download.progress =
        progress_manager.map(|manager| manager.start(download.paste.id, sizes.len()));
    let mut responses = stream::iter(sizes.into_iter().enumerate())
        .map(|(index, expected)| async move {
            let request = PullFileRequest {
                id: remote_id,
                chunk_index: index as i32,
            };
            client
                .pull_file_chunk(&request, peer, address, expected)
                .await
                .map(|bytes| (index, bytes))
                .map_err(|error| format!("Chunk {index} request failed: {error:?}"))
        })
        .buffer_unordered(CHUNKS_PER_DOWNLOAD);
    while let Some(response) = responses.next().await {
        match response {
            Ok((index, bytes)) => {
                // The blocking write owns the landing until it finishes, even if
                // the async caller is cancelled while awaiting the write.
                download = tokio::task::spawn_blocking(move || {
                    if let Err(error) = download.files.chunks[index].write(&bytes) {
                        download.landing.discard();
                        return Err(describe(error));
                    }
                    if let Some(progress) = &download.progress {
                        progress.mark_step(index);
                    }
                    Ok(download)
                })
                .await
                .map_err(describe)??;
            }
            Err(error) => {
                drop(responses);
                tokio::task::spawn_blocking(move || download.landing.discard())
                    .await
                    .map_err(describe)?;
                return Err(error);
            }
        }
    }
    Ok(download)
}

/// Kotlin `pullFilesViaWs`: requests the files one at a time and writes each after checking
/// it against its size and hash. On failure the landing is discarded.
async fn pull_whole_files(
    sessions: &WsSessionManager,
    peer: &str,
    files: &[WholeFile],
    mut download: Download,
    progress_manager: Option<&Arc<PasteSyncProgressManager>>,
) -> Result<Download, String> {
    download.progress =
        progress_manager.map(|manager| manager.start(download.paste.id, files.len()));
    let mut offset = 0;
    for (file_index, file) in files.iter().enumerate() {
        let request = serde_json::to_vec(&file.request).map_err(describe)?;
        let bytes = sessions
            .request(
                peer,
                message_type::FILE_PULL_REQUEST,
                request,
                message_type::FILE_PULL_RESPONSE,
                WS_FILE_TIMEOUT,
            )
            .await
            .map_err(|error| format!("Whole-file request failed: {error:?}"))
            .and_then(|bytes| {
                if bytes.len() as u64 == file.size && codec::hash(&bytes) == file.hash {
                    Ok(bytes)
                } else {
                    Err("Whole-file response failed size/hash validation".to_owned())
                }
            });
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                tokio::task::spawn_blocking(move || download.landing.discard())
                    .await
                    .map_err(describe)?;
                return Err(error);
            }
        };
        download = tokio::task::spawn_blocking(move || {
            if let Err(error) = download.files.write_at(offset, &bytes) {
                download.landing.discard();
                return Err(describe(error));
            }
            if let Some(progress) = &download.progress {
                progress.mark_step(file_index);
            }
            Ok(download)
        })
        .await
        .map_err(describe)??;
        offset += file.size;
    }
    Ok(download)
}

struct Download {
    landing: Landing,
    paste: PasteData,
    files: FilesIndex,
    progress: Option<ProgressGuard>,
}

pub(super) struct ClaimedDownload {
    landing: Landing,
    paste: PasteData,
    remote_id: i64,
}

struct Permits {
    _guard: Option<Arc<OwnedMutexGuard<()>>>,
    slot: Option<OwnedSemaphorePermit>,
}

struct Landing {
    id: i64,
    paste_uuid: String,
    peer: String,
    cleanup: Arc<PullCleanup>,
    runtime: Handle,
    directories: Vec<PathBuf>,
    remote_ingest: Option<Arc<RemotePasteIngest>>,
    suppressed: bool,
    // Keep the per-peer guard and download slot until the row no longer owns the receipt.
    permits: Option<Permits>,
}

impl Landing {
    fn discard(&mut self) {
        if let Some(_permits) = self.permits.take() {
            let notify_failed = !self.suppressed;
            let paste_uuid = notify_failed
                .then(|| self.paste_uuid.clone())
                .filter(|uuid| !uuid.trim().is_empty());
            let remote_ingest = notify_failed.then(|| self.remote_ingest.take()).flatten();
            self.cleanup.discard(
                &self.peer,
                self.id,
                std::mem::take(&mut self.directories),
                paste_uuid,
                remote_ingest,
            );
        }
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        if let Some(permits) = self.permits.take() {
            let id = self.id;
            let peer = std::mem::take(&mut self.peer);
            let cleanup = self.cleanup.clone();
            let directories = std::mem::take(&mut self.directories);
            let notify_failed = !self.suppressed;
            let paste_uuid = notify_failed
                .then(|| std::mem::take(&mut self.paste_uuid))
                .filter(|uuid| !uuid.trim().is_empty());
            let remote_ingest = notify_failed.then(|| self.remote_ingest.take()).flatten();
            self.runtime.spawn_blocking(move || {
                let _permits = permits;
                cleanup.discard(&peer, id, directories, paste_uuid, remote_ingest);
            });
        }
    }
}

struct InterruptedPullCleanup {
    id: i64,
    directories: Vec<PathBuf>,
    paste_uuid: Option<String>,
    remote_ingest: Option<Arc<RemotePasteIngest>>,
}

type InterruptedPulls = HashMap<String, Vec<InterruptedPullCleanup>>;

struct PullCleanup {
    dao: Arc<SqlPasteDao>,
    pending: Mutex<InterruptedPulls>,
}

impl PullCleanup {
    fn retry(&self, peer: &str) {
        let pending = lock(&self.pending).remove(peer).unwrap_or_default();
        for item in pending {
            self.discard(
                peer,
                item.id,
                item.directories,
                item.paste_uuid,
                item.remote_ingest,
            );
        }
    }

    fn discard(
        &self,
        peer: &str,
        id: i64,
        directories: Vec<PathBuf>,
        paste_uuid: Option<String>,
        remote_ingest: Option<Arc<RemotePasteIngest>>,
    ) {
        if discard_file_receive(&self.dao, id, &directories) {
            if let Some(ingest) = remote_ingest {
                ingest.notify_lan_file_receive_failed(id, paste_uuid.as_deref());
            }
        } else {
            lock(&self.pending)
                .entry(peer.to_owned())
                .or_default()
                .push(InterruptedPullCleanup {
                    id,
                    directories,
                    paste_uuid,
                    remote_ingest,
                });
        }
    }
}

fn describe(error: impl Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{PasteType, create};

    use super::*;

    #[test]
    fn whole_file_names_split_on_either_separator() {
        let tree = |name: &str| {
            (
                name.into(),
                FileInfoTree::File {
                    size: 1,
                    hash: "h".into(),
                },
            )
        };
        let item = create::files(
            Vec::new(),
            None,
            vec!["dir/a.txt".into(), "dir\\b.txt".into()],
            [tree("a.txt"), tree("b.txt")].into_iter().collect(),
            None,
        );
        let paste = PasteData {
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(item)),
            ..PasteData::default()
        };
        let names: Vec<_> = whole_files(&paste)
            .unwrap()
            .into_iter()
            .map(|file| match file.request {
                WsPullFileRequest::Whole { file_name, .. } => file_name,
                WsPullFileRequest::Chunk { .. } => unreachable!(),
            })
            .collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
    }
}
