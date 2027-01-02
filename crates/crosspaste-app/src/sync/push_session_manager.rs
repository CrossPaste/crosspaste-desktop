//! Receive sessions for Kotlin's chunked HTTP push protocol.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, TryLockError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use crosspaste_crypto::signature::{sign_data, verify_data};
use crosspaste_storage::paste::files::{
    ExternalReceiveKind, file_push_directories, file_receive_directories,
};
use crosspaste_storage::paste::{
    CompleteFileReceiveOutcome, FileReceivePrepare, SourceIcon, SqlPasteDao,
};
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::concurrency::lock;
use crate::config::AppConfig;
use crate::ports::RemotePasteSink;
use crate::sync::file_receive_destination::{FileReceiveDestination, discard_file_receive};
use crate::sync::files_index::{CHUNK_SIZE, FilesIndex, validate_file_transfer_metadata};
use crate::sync::paste_sync_queue::PasteSyncQueue;
use crate::sync::progress::{PasteSyncProgressManager, ProgressGuard};
use crate::sync::remote_paste_ingest::{RemoteIngestDecision, RemoteOrigin, RemotePasteIngest};

const MAX_ACTIVE: usize = 16;
const SESSION_TTL: Duration = Duration::from_secs(90);
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(15);

struct InterruptedPushCleanup {
    id: i64,
    directories: Vec<PathBuf>,
    paste_uuid: Option<String>,
    notify_cloud_takeover: bool,
}

pub struct PushSessionManager {
    dao: Arc<SqlPasteDao>,
    paths: Arc<UserDataPathProvider>,
    identity: Arc<SecureKeyPair>,
    destination: FileReceiveDestination,
    pasteboard: Option<Arc<dyn RemotePasteSink>>,
    sync_queue: Option<Arc<PasteSyncQueue>>,
    remote_ingest: Option<Arc<RemotePasteIngest>>,
    accepting: RwLock<bool>,
    slots: Arc<Semaphore>,
    sessions: Mutex<HashMap<i64, Arc<PushSession>>>,
    interrupted: Mutex<Vec<InterruptedPushCleanup>>,
    progress_manager: Option<Arc<PasteSyncProgressManager>>,
}

struct PushSession {
    paste: PasteData,
    origin: RemoteOrigin,
    receipt: Option<i64>,
    relay_seen: BTreeSet<String>,
    token: String,
    files: FilesIndex,
    directories: Vec<PathBuf>,
    // Chunks may write concurrently. Finalization and discard take this lock exclusively.
    transfer: RwLock<()>,
    chunk_writes: Vec<Mutex<()>>,
    progress: Mutex<Progress>,
    progress_guard: Option<ProgressGuard>,
    _slot: OwnedSemaphorePermit,
}

struct Progress {
    received: Vec<bool>,
    remaining: usize,
    last_activity: Instant,
    state: SessionState,
}

#[derive(PartialEq, Eq)]
enum SessionState {
    Active,
    Complete,
    Discarding,
}

impl PushSessionManager {
    pub fn new(
        dao: Arc<SqlPasteDao>,
        paths: Arc<UserDataPathProvider>,
        identity: Arc<SecureKeyPair>,
        config: &AppConfig,
    ) -> Self {
        Self {
            dao,
            paths,
            identity,
            destination: FileReceiveDestination::new(config),
            pasteboard: None,
            sync_queue: None,
            remote_ingest: None,
            accepting: RwLock::new(true),
            slots: Arc::new(Semaphore::new(MAX_ACTIVE)),
            sessions: Mutex::default(),
            interrupted: Mutex::default(),
            progress_manager: None,
        }
    }

    pub fn with_progress_manager(mut self, progress: Arc<PasteSyncProgressManager>) -> Self {
        self.progress_manager = Some(progress);
        self
    }

    pub fn with_pasteboard<S: RemotePasteSink + 'static>(mut self, pasteboard: Arc<S>) -> Self {
        self.pasteboard = Some(pasteboard);
        self
    }

    pub fn with_sync_queue(mut self, sync_queue: Arc<PasteSyncQueue>) -> Self {
        self.sync_queue = Some(sync_queue);
        self
    }

    pub fn with_remote_ingest(mut self, remote_ingest: Arc<RemotePasteIngest>) -> Self {
        self.remote_ingest = Some(remote_ingest);
        self
    }

    pub fn with_config_manager(
        mut self,
        config_manager: Arc<crate::config::ConfigManager>,
    ) -> Self {
        self.destination = self.destination.with_config_manager(config_manager);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_downloads(mut self, downloads: PathBuf) -> Self {
        self.destination = self.destination.with_downloads(downloads);
        self
    }

    pub fn prepare(&self, paste: PasteData) -> Result<PushPrepareResponse, Code> {
        self.prepare_with_seen(paste, BTreeSet::new())
    }

    pub fn prepare_with_seen(
        &self,
        paste: PasteData,
        relay_seen: BTreeSet<String>,
    ) -> Result<PushPrepareResponse, Code> {
        let origin = RemoteOrigin::lan(paste.app_instance_id.clone(), None);
        self.prepare_with_origin(paste, origin, relay_seen)
    }

    pub fn prepare_with_origin(
        &self,
        mut paste: PasteData,
        origin: RemoteOrigin,
        relay_seen: BTreeSet<String>,
    ) -> Result<PushPrepareResponse, Code> {
        let accepting = self.accepting.read().unwrap_or_else(|e| e.into_inner());
        if !*accepting {
            return Err(Code::PUSH_SESSION_REJECTED);
        }
        if !paste.is_file_type() {
            return Err(Code::PUSH_NOT_FILE_TYPE);
        }
        crosspaste_core::paste::native_formats::sanitize_native_formats_in_paste(
            &mut paste,
            crosspaste_core::paste::native_formats::MAX_NATIVE_FORMATS_TOTAL_BYTES,
        );
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::PUSH_SESSION_REJECTED)?;
        validate_file_transfer_metadata(&paste).map_err(|error| rejected(&paste, error))?;
        let remote_id = paste.id;
        let receipt = match self
            .dao
            .prepare_file_push(&mut paste)
            .map_err(|error| rejected(&paste, error))?
        {
            FileReceivePrepare::Prepared { receipt_bound } => receipt_bound.then_some(remote_id),
            FileReceivePrepare::UnknownPeer => return Err(Code::NOT_FOUND_APP_INSTANCE_ID),
            FileReceivePrepare::ReceiveDisabled => {
                return Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
            }
            FileReceivePrepare::AlreadyReceiving | FileReceivePrepare::NoPendingReceipt => {
                return Err(Code::PUSH_SESSION_REJECTED);
            }
        };

        let mut created_directories = Vec::new();
        let files = FilesIndex::prepare_with_destination(
            &self.destination,
            &mut paste,
            &self.dao,
            ExternalReceiveKind::Push,
            &mut created_directories,
        );
        let files = match files {
            Ok(files) => files,
            Err(error) => {
                let paste_uuid =
                    (!paste.paste_uuid.trim().is_empty()).then(|| paste.paste_uuid.clone());
                if self.discard(paste.id, &created_directories) {
                    self.notify_lan_receive_failed(paste.id, paste_uuid.as_deref());
                } else {
                    lock(&self.interrupted).push(InterruptedPushCleanup {
                        id: paste.id,
                        directories: created_directories,
                        paste_uuid,
                        notify_cloud_takeover: true,
                    });
                }
                return Err(rejected(&paste, error));
            }
        };
        let token = URL_SAFE_NO_PAD.encode(sign_data(
            &self.identity.sign.secret,
            &token_payload(&paste),
        ));
        let chunk_count = files.chunks.len();
        let response = PushPrepareResponse {
            paste_id: paste.id,
            chunk_count: chunk_count as i32,
            chunk_size: CHUNK_SIZE as i64,
            session_token: token.clone(),
            need_icon: self.missing_source_icon(&paste).is_some(),
        };
        let progress_guard = self
            .progress_manager
            .as_ref()
            .map(|manager| manager.start(paste.id, chunk_count));
        lock(&self.sessions).insert(
            paste.id,
            Arc::new(PushSession {
                paste,
                origin,
                receipt,
                relay_seen,
                token,
                files,
                directories: created_directories,
                transfer: RwLock::new(()),
                chunk_writes: (0..chunk_count).map(|_| Mutex::new(())).collect(),
                progress: Mutex::new(Progress {
                    received: vec![false; chunk_count],
                    remaining: chunk_count,
                    last_activity: Instant::now(),
                    state: SessionState::Active,
                }),
                progress_guard,
                _slot: slot,
            }),
        );
        Ok(response)
    }

    fn missing_source_icon<'a>(&self, paste: &'a PasteData) -> Option<&'a str> {
        let source = paste.source.as_deref()?;
        let icon = SourceIcon::new(&self.paths, &paste.app_instance_id, source)?;
        match icon.is_cached() {
            Ok(cached) => (!cached).then_some(source),
            Err(error) => {
                tracing::debug!(peer = %paste.app_instance_id, %error, "Could not inspect pushed paste icon cache");
                None
            }
        }
    }

    pub fn upload_chunk(
        &self,
        id: i64,
        peer: &str,
        token: &str,
        index: i32,
        bytes: &[u8],
    ) -> Result<(), Code> {
        let Some(session) = self.authorized_session(id, peer, token)? else {
            let paste = self.completed_on_disk(id, peer, token)?;
            return check_length(bytes, completed_chunk_size(&paste, index)?);
        };
        let index = index as usize;
        let chunk = session
            .files
            .chunks
            .get(index)
            .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        check_length(bytes, chunk.size)?;
        let ready = {
            // A retry of this chunk must observe the first successful write before
            // deciding whether to write. Other offsets can proceed independently.
            let _chunk = lock(&session.chunk_writes[index]);
            let _transfer = session.transfer.read().unwrap_or_else(|e| e.into_inner());
            let mut progress = lock(&session.progress);
            match progress.state {
                SessionState::Discarding => return Err(Code::NOT_FOUND_PUSH_SESSION),
                SessionState::Complete => return Ok(()),
                SessionState::Active => {}
            }
            if !progress.received[index] {
                progress.last_activity = Instant::now();
                drop(progress);
                chunk.write(bytes).map_err(|error| {
                    tracing::warn!(id, index, %error, "Failed to write push chunk");
                    Code::UNKNOWN_ERROR
                })?;
                progress = lock(&session.progress);
                progress.received[index] = true;
                progress.remaining -= 1;
                if let Some(guard) = &session.progress_guard {
                    guard.mark_step(index);
                }
            }
            progress.last_activity = Instant::now();
            progress.remaining == 0
        };
        if ready {
            let _transfer = session.transfer.write().unwrap_or_else(|e| e.into_inner());
            self.finalize(&session)?;
        }
        Ok(())
    }

    pub fn check_chunk(&self, id: i64, peer: &str, token: &str, index: i32) -> Result<(), Code> {
        let session = self.authorized_session(id, peer, token)?;
        if let Some(session) = session {
            if lock(&session.progress).state == SessionState::Discarding {
                return Err(Code::NOT_FOUND_PUSH_SESSION);
            }
            session
                .files
                .chunks
                .get(index as usize)
                .ok_or(Code::OUT_RANGE_CHUNK_INDEX)?;
        } else {
            let paste = self.completed_on_disk(id, peer, token)?;
            completed_chunk_size(&paste, index)?;
        }
        Ok(())
    }

    /// Returns missing chunks and, once committed, the source if its icon still needs a pull.
    /// Recheck the cache even when the last chunk already removed the in-memory session.
    pub fn complete(
        &self,
        id: i64,
        peer: &str,
        token: &str,
    ) -> Result<(Vec<i32>, Option<String>), Code> {
        let Some(session) = self.authorized_session(id, peer, token)? else {
            let paste = self.completed_on_disk(id, peer, token)?;
            return Ok((
                Vec::new(),
                self.missing_source_icon(&paste).map(str::to_owned),
            ));
        };
        let progress = lock(&session.progress);
        if progress.state == SessionState::Discarding {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        let missing: Vec<_> = progress
            .received
            .iter()
            .enumerate()
            .filter_map(|(index, received)| (!received).then_some(index as i32))
            .collect();
        drop(progress);
        if missing.is_empty() {
            let _transfer = session.transfer.write().unwrap_or_else(|e| e.into_inner());
            self.finalize(&session)?;
            return Ok((
                missing,
                self.missing_source_icon(&session.paste).map(str::to_owned),
            ));
        }
        Ok((missing, None))
    }

    fn authorized_session(
        &self,
        id: i64,
        peer: &str,
        token: &str,
    ) -> Result<Option<Arc<PushSession>>, Code> {
        let session = lock(&self.sessions).get(&id).cloned();
        if session.as_ref().is_some_and(|session| {
            session.paste.app_instance_id != peer
                || !constant_time_equals(session.token.as_bytes(), token.as_bytes())
        }) {
            return Err(Code::NOT_FOUND_PUSH_SESSION);
        }
        Ok(session)
    }

    fn completed_on_disk(&self, id: i64, peer: &str, token: &str) -> Result<PasteData, Code> {
        let signature = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| Code::NOT_FOUND_PUSH_SESSION)?;
        let paste = self.dao.get_loaded_paste_data(id).map_err(|error| {
            tracing::warn!(id, %error, "Failed to check durable push completion");
            Code::PUSH_COMPLETE_FAIL
        })?;
        if let Some(paste) = paste
            && paste.remote
            && paste.app_instance_id == peer
            && !file_push_directories(&paste, &self.paths).is_empty()
            && verify_data(
                &self.identity.sign.public,
                &signature,
                &token_payload(&paste),
            )
        {
            return Ok(paste);
        }
        Err(Code::NOT_FOUND_PUSH_SESSION)
    }

    /// Called with exclusive access to the transfer, after every chunk has landed.
    fn finalize(&self, session: &PushSession) -> Result<(), Code> {
        match lock(&session.progress).state {
            SessionState::Complete => return Ok(()),
            SessionState::Discarding => return Err(Code::NOT_FOUND_PUSH_SESSION),
            SessionState::Active => {}
        }
        let id = session.paste.id;
        if let Some(ingest) = &self.remote_ingest
            && matches!(
                ingest.check_before_file_finalize(id, &session.origin),
                RemoteIngestDecision::Suppress(_)
            )
        {
            lock(&session.progress).state = SessionState::Discarding;
            lock(&self.sessions).remove(&id);
            if let Some(guard) = &session.progress_guard {
                guard.clear();
            }
            if !self.discard(id, &session.directories) {
                lock(&self.interrupted).push(InterruptedPushCleanup {
                    id,
                    directories: session.directories.clone(),
                    paste_uuid: None,
                    notify_cloud_takeover: false,
                });
            }
            if let Some(remote_id) = session.receipt {
                let mut suppressed = session.paste.clone();
                suppressed.id = remote_id;
                let _ = self.dao.receive_live_paste(&suppressed, false);
            }
            return Ok(());
        }
        session
            .files
            .sync_files(&session.directories)
            .map_err(|error| {
                tracing::warn!(id, %error, "Failed to sync pushed files");
                Code::PUSH_COMPLETE_FAIL
            })?;
        let active_account = self
            .remote_ingest
            .as_ref()
            .and_then(|ingest| ingest.active_account_id());
        match self
            .dao
            .complete_file_push_with_account(
                &session.paste,
                session.receipt,
                active_account.as_deref(),
            )
            .map_err(|error| {
                tracing::warn!(id, %error, "Failed to commit pushed files");
                Code::PUSH_COMPLETE_FAIL
            })? {
            CompleteFileReceiveOutcome::Committed => {}
            CompleteFileReceiveOutcome::Suppressed(_) => {
                lock(&session.progress).state = SessionState::Discarding;
                lock(&self.sessions).remove(&id);
                if let Some(guard) = &session.progress_guard {
                    guard.clear();
                }
                if !self.discard(id, &session.directories) {
                    lock(&self.interrupted).push(InterruptedPushCleanup {
                        id,
                        directories: session.directories.clone(),
                        paste_uuid: None,
                        notify_cloud_takeover: false,
                    });
                }
                return Ok(());
            }
            CompleteFileReceiveOutcome::NotFoundOrStale => {
                return Err(Code::NOT_FOUND_PUSH_SESSION);
            }
        }
        lock(&session.progress).state = SessionState::Complete;
        lock(&self.sessions).remove(&id);
        if let Some(guard) = &session.progress_guard {
            guard.clear();
        }
        if let Some(ingest) = &self.remote_ingest {
            ingest.on_pushed_file_landed(
                &session.paste,
                session.origin.clone(),
                session.relay_seen.clone(),
            );
        } else {
            if let Some(pasteboard) = &self.pasteboard {
                pasteboard.enqueue_remote_paste(session.paste.clone());
            }
            if let Some(sync_queue) = &self.sync_queue {
                sync_queue.enqueue_relay_origin_guarded(
                    session.paste.id,
                    session.origin.clone(),
                    session.relay_seen.clone(),
                    Some(crate::sync::paste_sync_queue::RelayPasteGuard::from_paste(
                        &session.paste,
                        false,
                    )),
                );
            }
        }
        Ok(())
    }

    pub fn recover_interrupted(&self) -> Result<(), crosspaste_storage::Error> {
        let mut accepting = self.accepting.write().unwrap_or_else(|e| e.into_inner());
        *lock(&self.interrupted) = self
            .dao
            .discard_interrupted_receives()?
            .into_iter()
            .map(|paste| {
                let directories = file_receive_directories(&paste, &self.paths);
                let paste_uuid = (!paste.paste_uuid.trim().is_empty()).then_some(paste.paste_uuid);
                InterruptedPushCleanup {
                    id: paste.id,
                    directories,
                    paste_uuid,
                    notify_cloud_takeover: true,
                }
            })
            .collect();
        self.retry_interrupted_cleanup();
        *accepting = true;
        Ok(())
    }

    pub fn sweep_expired(&self) {
        self.sweep(false);
    }

    pub fn stop(&self) {
        *self.accepting.write().unwrap_or_else(|e| e.into_inner()) = false;
        self.sweep(true);
    }

    fn sweep(&self, stopping: bool) {
        self.retry_interrupted_cleanup();
        let sessions: Vec<_> = lock(&self.sessions).values().cloned().collect();
        for session in sessions {
            let transfer = if stopping {
                session.transfer.write().unwrap_or_else(|e| e.into_inner())
            } else {
                match session.transfer.try_write() {
                    Ok(transfer) => transfer,
                    Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                }
            };
            let mut progress = lock(&session.progress);
            if progress.state != SessionState::Active
                || (!stopping && progress.last_activity.elapsed() < SESSION_TTL)
            {
                continue;
            }
            if progress.remaining == 0 {
                drop(progress);
                if self.finalize(&session).is_ok() {
                    continue;
                }
                progress = lock(&session.progress);
            }
            progress.state = SessionState::Discarding;
            drop(progress);
            lock(&self.sessions).remove(&session.paste.id);
            if let Some(guard) = &session.progress_guard {
                guard.clear();
            }
            let id = session.paste.id;
            let paste_uuid = (!session.paste.paste_uuid.trim().is_empty())
                .then(|| session.paste.paste_uuid.clone());
            let directories = session.directories.clone();
            let notify_cloud_takeover = !stopping;
            drop(transfer);
            drop(session);
            if self.discard(id, &directories) {
                if notify_cloud_takeover {
                    self.notify_lan_receive_failed(id, paste_uuid.as_deref());
                }
            } else {
                lock(&self.interrupted).push(InterruptedPushCleanup {
                    id,
                    directories,
                    paste_uuid,
                    notify_cloud_takeover,
                });
            }
        }
    }

    fn retry_interrupted_cleanup(&self) {
        let interrupted = std::mem::take(&mut *lock(&self.interrupted));
        let mut remaining = Vec::new();
        for item in interrupted {
            if self.discard(item.id, &item.directories) {
                if item.notify_cloud_takeover {
                    self.notify_lan_receive_failed(item.id, item.paste_uuid.as_deref());
                }
            } else {
                remaining.push(item);
            }
        }
        lock(&self.interrupted).append(&mut remaining);
    }

    fn notify_lan_receive_failed(&self, id: i64, paste_uuid: Option<&str>) {
        if let Some(ingest) = &self.remote_ingest {
            ingest.notify_lan_file_receive_failed(id, paste_uuid);
        }
    }

    fn discard(&self, id: i64, directories: &[PathBuf]) -> bool {
        discard_file_receive(&self.dao, id, directories)
    }
}

fn check_length(bytes: &[u8], expected: usize) -> Result<(), Code> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(Code::INVALID_PARAMETER)
    }
}

fn completed_chunk_size(paste: &PasteData, index: i32) -> Result<usize, Code> {
    let total = paste
        .appear_items()
        .filter_map(|item| match item {
            PasteItem::Files(files) | PasteItem::Images(files) => u64::try_from(files.size).ok(),
            _ => None,
        })
        .fold(0, u64::saturating_add);
    let offset = u64::try_from(index).map_err(|_| Code::OUT_RANGE_CHUNK_INDEX)? * CHUNK_SIZE as u64;
    if offset >= total.max(1) {
        return Err(Code::OUT_RANGE_CHUNK_INDEX);
    }
    Ok((total - offset).min(CHUNK_SIZE as u64) as usize)
}

fn rejected(paste: &PasteData, error: impl std::fmt::Display) -> Code {
    tracing::warn!(peer = %paste.app_instance_id, %error, "Rejected file push preparation");
    Code::PUSH_SESSION_REJECTED
}

/// A token can be verified after a restart without adding a table to the Kotlin schema.
fn token_payload(paste: &PasteData) -> Vec<u8> {
    let mut data = b"crosspaste-http-file-push-v1\0".to_vec();
    data.extend(paste.id.to_be_bytes());
    data.extend(paste.create_time.to_be_bytes());
    data.extend(paste.app_instance_id.as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{FileInfoTree, PasteType, create};
    use crosspaste_storage::paste::files::get_file_paths;
    use crosspaste_storage::sync::sync_state;

    use super::*;
    use crate::sync::test_support::Device;

    use crosspaste_storage::Database;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
    use std::fs;

    fn remote_file(id: i64, name: &str) -> PasteData {
        let files = create::files(
            Vec::new(),
            None,
            vec![name.into()],
            [(
                name.into(),
                FileInfoTree::File {
                    size: 2,
                    hash: name.into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        PasteData {
            id,
            app_instance_id: "phone".into(),
            remote: true,
            paste_type: PasteType::FILE.code,
            hash: files.hash.clone(),
            size: files.size,
            paste_appear_item: Some(PasteItem::Files(files)),
            ..PasteData::default()
        }
    }

    fn external_config(base: &std::path::Path) -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.sync.max_backup_file_size_mib = 0;
        cfg.sync.large_file_destination_path = base.to_str().unwrap().into();
        cfg
    }

    #[tokio::test(start_paused = true)]
    async fn expired_upload_releases_its_slot_and_pending_receipt_is_retryable() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let sessions = PushSessionManager::new(
            dao.clone(),
            paths.clone(),
            desktop.secure_store.secure_key_pair().clone(),
            &crate::config::AppConfig::default(),
        );
        let paste = remote_file(11, "test.bin");
        let first = sessions.prepare(paste.clone()).unwrap();
        let loading = dao.get_loading_paste_data(first.paste_id).unwrap().unwrap();
        let path = &get_file_paths(loading.paste_appear_item.as_ref().unwrap(), &paths)[0];
        tokio::time::advance(SESSION_TTL - Duration::from_secs(1)).await;
        sessions.sweep_expired();
        assert!(path.exists());
        desktop
            .database
            .connection()
            .execute_batch(
                "CREATE TRIGGER fail_push_cleanup BEFORE DELETE ON PasteDataEntity
BEGIN SELECT RAISE(ABORT, 'injected push cleanup failure'); END;",
            )
            .unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        sessions.sweep_expired();
        assert!(!path.exists());
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert!(
            !sessions
                .sessions
                .lock()
                .unwrap()
                .contains_key(&first.paste_id)
        );
        assert_eq!(sessions.interrupted.lock().unwrap().len(), 1);
        desktop
            .database
            .connection()
            .execute_batch("DROP TRIGGER fail_push_cleanup")
            .unwrap();
        sessions.sweep_expired();
        assert!(sessions.interrupted.lock().unwrap().is_empty());
        let id_directory = path.ancestors().nth(3).unwrap();
        assert!(!id_directory.exists());
        assert!(
            dao.get_no_delete_paste_data(first.paste_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert_eq!(
            sessions.complete(first.paste_id, "phone", &first.session_token),
            Err(Code::NOT_FOUND_PUSH_SESSION)
        );
        assert_eq!(
            dao.reserve_pull_receipts("phone", &[paste.id]).unwrap(),
            [paste.id]
        );
        let retry = sessions.prepare(paste).unwrap();
        assert_ne!(first.paste_id, retry.paste_id);
        assert!(
            sessions
                .upload_chunk(retry.paste_id, "phone", &retry.session_token, 0, b"ok")
                .is_ok()
        );
        assert_eq!(dao.pull_after_id("phone").unwrap(), Some(11));
    }

    #[tokio::test(start_paused = true)]
    async fn external_preallocation_failure_and_expiry_release_slots_and_receipts() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let storage = tempfile::tempdir().unwrap();
        let base = crosspaste_storage::path::normalize_windows_verbatim_path(
            &storage.path().canonicalize().unwrap(),
        );
        let external = base.join("external");
        fs::create_dir(&external).unwrap();
        let paths = Arc::new(UserDataPathProvider::new(base.join("managed")));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let sessions = PushSessionManager::new(
            dao.clone(),
            paths.clone(),
            desktop.secure_store.secure_key_pair().clone(),
            &external_config(&external),
        );
        // Fail deterministically right after external directory + file preallocation creates
        // entries in `external` and writes `.crosspaste-landing`, verifying rollback deletes the
        // preallocated external entries, managed record, loading row, slot, and pull receipt on
        // every OS (including Windows long-path NTFS).
        let mut dir_children = indexmap::IndexMap::new();
        dir_children.insert(
            "child:bad.bin".into(),
            FileInfoTree::File {
                size: 2,
                hash: "sanitized-child".into(),
            },
        );
        let failing_files = create::files(
            Vec::new(),
            None,
            vec!["incoming".into()],
            [(
                "incoming".into(),
                FileInfoTree::Dir {
                    tree: dir_children,
                    size: 2,
                    hash: "incoming-dir".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let failing_external = PasteData {
            id: 11,
            app_instance_id: "phone".into(),
            remote: true,
            paste_type: PasteType::FILE.code,
            hash: failing_files.hash.clone(),
            size: failing_files.size,
            paste_appear_item: Some(PasteItem::Files(failing_files)),
            ..PasteData::default()
        };
        desktop
            .database
            .connection()
            .execute_batch(
                "CREATE TRIGGER fail_external_prepare_commit BEFORE UPDATE ON PasteDataEntity
WHEN instr(NEW.pasteAppearItem, 'child_bad.bin') > 0
BEGIN SELECT RAISE(ABORT, 'injected external preallocation commit failure'); END;",
            )
            .unwrap();
        assert!(matches!(
            sessions.prepare(failing_external),
            Err(Code::PUSH_SESSION_REJECTED)
        ));
        desktop
            .database
            .connection()
            .execute_batch("DROP TRIGGER fail_external_prepare_commit")
            .unwrap();
        // Confirm execution actually entered external landing/preallocation (creating the managed
        // date parent) before the trigger aborted and rollback cleaned up all external entries.
        assert!(base.join("managed").join("files").join("phone").exists());
        assert!(fs::read_dir(&external).unwrap().next().is_none());
        assert!(dao.get_paste_data_list(10).unwrap().is_empty());
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert_eq!(dao.reserve_pull_receipts("phone", &[11]).unwrap(), [11]);

        // The user already has a file with the incoming name.
        let existing = external.join("test.bin");
        fs::write(&existing, b"user").unwrap();
        let paste = remote_file(11, "test.bin");
        let session = sessions.prepare(paste.clone()).unwrap();
        assert!(
            session.paste_id > 1,
            "failed external prepare must have committed and then rolled back its loading row"
        );
        let row = dao
            .get_loading_paste_data(session.paste_id)
            .unwrap()
            .unwrap();
        let [record]: [PathBuf; 1] = file_push_directories(&row, &paths).try_into().unwrap();
        assert!(paths.contains(&record));
        let [partial]: [PathBuf; 1] =
            get_file_paths(row.paste_appear_item.as_ref().unwrap(), &paths)
                .try_into()
                .unwrap();
        assert_eq!(partial, external.join("test(1).bin"));
        assert_eq!(fs::metadata(&partial).unwrap().len(), 2);
        let unrelated = external.join("keep.txt");
        fs::write(&unrelated, b"unrelated").unwrap();
        tokio::time::advance(SESSION_TTL).await;
        sessions.sweep_expired();
        assert!(!record.exists());
        assert!(!partial.exists());
        assert_eq!(fs::read(&existing).unwrap(), b"user");
        assert_eq!(fs::read(unrelated).unwrap(), b"unrelated");
        assert!(
            dao.get_no_delete_paste_data(session.paste_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(sessions.slots.available_permits(), MAX_ACTIVE);
        assert_eq!(dao.reserve_pull_receipts("phone", &[11]).unwrap(), [11]);
        let retry = sessions.prepare(paste).unwrap();
        assert_ne!(retry.paste_id, session.paste_id);
        sessions
            .upload_chunk(retry.paste_id, "phone", &retry.session_token, 0, b"ok")
            .unwrap();
        assert_eq!(dao.pull_after_id("phone").unwrap(), Some(11));
    }

    #[tokio::test]
    async fn external_push_restart_recovers_receipts_and_recognizes_only_push_tokens() {
        for detach in [false, true] {
            let desktop = Device::new("desktop");
            let phone = Device::new("phone");
            let storage = tempfile::tempdir().unwrap();
            let base = crosspaste_storage::path::normalize_windows_verbatim_path(
                &storage.path().canonicalize().unwrap(),
            );
            let external = base.join("configured");
            let downloads = base.join("Downloads");
            let detached = base.join("detached");
            fs::create_dir(&external).unwrap();
            let config = external_config(&external);
            let paths = Arc::new(UserDataPathProvider::new(base.join("managed")));
            let database_path = base.join("receipts.db");
            let db = Arc::new(Database::open(&database_path).unwrap());
            SqlSyncRuntimeInfoDao::new(db.clone())
                .insert_or_update_sync_info(
                    &phone.sync_info_factory.create_sync_info(Vec::new()).await,
                    None,
                )
                .unwrap();
            let open_dao = |db| {
                Arc::new(SqlPasteDao::new(
                    desktop.app_info.clone(),
                    db,
                    paths.clone(),
                ))
            };
            let dao = open_dao(db);
            let identity = desktop.secure_store.secure_key_pair().clone();
            let start = |dao| {
                PushSessionManager::new(dao, paths.clone(), identity.clone(), &config)
                    .with_downloads(downloads.clone())
            };
            let sessions = start(dao.clone());

            let complete = sessions.prepare(remote_file(10, "completed.bin")).unwrap();
            sessions
                .upload_chunk(
                    complete.paste_id,
                    "phone",
                    &complete.session_token,
                    0,
                    b"ok",
                )
                .unwrap();
            let completed = dao
                .get_loaded_paste_data(complete.paste_id)
                .unwrap()
                .unwrap();
            let [completed_path]: [PathBuf; 1] =
                get_file_paths(completed.paste_appear_item.as_ref().unwrap(), &paths)
                    .try_into()
                    .unwrap();
            let pending = remote_file(11, "interrupted.bin");
            let interrupted = sessions.prepare(pending.clone()).unwrap();
            let row = dao
                .get_loading_paste_data(interrupted.paste_id)
                .unwrap()
                .unwrap();
            let [partial]: [PathBuf; 1] =
                get_file_paths(row.paste_appear_item.as_ref().unwrap(), &paths)
                    .try_into()
                    .unwrap();
            fs::write(&partial, b"no").unwrap();

            let mut pull = remote_file(12, "pulled.bin");
            assert!(matches!(
                dao.prepare_live_file_pull(&mut pull).unwrap(),
                FileReceivePrepare::Prepared {
                    receipt_bound: true
                },
            ));
            let mut landing = Vec::new();
            let index = FilesIndex::prepare_with_destination(
                &sessions.destination,
                &mut pull,
                &dao,
                ExternalReceiveKind::Pull,
                &mut landing,
            )
            .unwrap();
            index.chunks[0].write(b"ok").unwrap();
            assert!(dao.complete_file_pull(&pull, 12).unwrap());
            // Even a signature over the right id, timestamp and peer cannot turn a pull into a push.
            let pull_token =
                URL_SAFE_NO_PAD.encode(sign_data(&identity.sign.secret, &token_payload(&pull)));

            drop(sessions);
            drop(dao);
            if detach {
                fs::rename(&external, &detached).unwrap();
            }

            let dao = open_dao(Arc::new(Database::open(&database_path).unwrap()));
            let restarted = start(dao.clone());
            restarted.recover_interrupted().unwrap();
            assert!(!partial.exists());
            assert!(
                dao.get_no_delete_paste_data(interrupted.paste_id)
                    .unwrap()
                    .is_none()
            );
            let completed_path = if detach {
                assert_eq!(
                    fs::read(detached.join(partial.strip_prefix(&external).unwrap())).unwrap(),
                    b"no"
                );
                detached.join(completed_path.strip_prefix(&external).unwrap())
            } else {
                completed_path
            };
            assert_eq!(fs::read(completed_path).unwrap(), b"ok");
            for _ in 0..2 {
                assert_eq!(
                    restarted.complete(complete.paste_id, "phone", &complete.session_token),
                    Ok((Vec::new(), None))
                );
            }
            assert_eq!(
                restarted.complete(pull.id, "phone", &pull_token),
                Err(Code::NOT_FOUND_PUSH_SESSION)
            );
            assert_eq!(
                restarted.complete(complete.paste_id, "phone", "invalid-token"),
                Err(Code::NOT_FOUND_PUSH_SESSION)
            );
            assert_eq!(dao.reserve_pull_receipts("phone", &[11]).unwrap(), [11]);
            let retry = restarted.prepare(pending).unwrap();
            restarted
                .upload_chunk(retry.paste_id, "phone", &retry.session_token, 0, b"ok")
                .unwrap();
            let row = dao.get_loaded_paste_data(retry.paste_id).unwrap().unwrap();
            let [path]: [PathBuf; 1] =
                get_file_paths(row.paste_appear_item.as_ref().unwrap(), &paths)
                    .try_into()
                    .unwrap();
            assert_eq!(
                path,
                if detach { &downloads } else { &external }.join("interrupted.bin")
            );
            assert_eq!(fs::read(path).unwrap(), b"ok");
            if !detach {
                // The destination holds the received files and nothing else.
                let mut entries: Vec<_> = fs::read_dir(&external)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name())
                    .collect();
                entries.sort();
                assert_eq!(entries, ["completed.bin", "interrupted.bin", "pulled.bin"]);
            }
            assert!(
                dao.reserve_pull_receipts("phone", &[11])
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn complete_enqueues_received_file_matching_database_path() {
        use crosspaste_platform::pasteboard::{PasteboardContents, Representation};

        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let (pasteboard, writes) =
            crate::paste::pasteboard_service::recording_pasteboard_service(paths.clone());
        pasteboard.start();

        let manager = PushSessionManager::new(
            dao.clone(),
            paths.clone(),
            desktop.secure_store.secure_key_pair().clone(),
            &AppConfig::default(),
        )
        .with_pasteboard(pasteboard.clone());
        let prepared = manager.prepare(remote_file(42, "hello.txt")).unwrap();
        manager
            .upload_chunk(
                prepared.paste_id,
                "phone",
                &prepared.session_token,
                0,
                b"ok",
            )
            .unwrap();
        assert_eq!(
            manager.complete(prepared.paste_id, "phone", &prepared.session_token),
            Ok((Vec::new(), None))
        );

        for _ in 0..30 {
            if !writes.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        pasteboard.stop();

        let row = dao
            .get_loaded_paste_data(prepared.paste_id)
            .unwrap()
            .unwrap();
        let db_paths = get_file_paths(row.paste_appear_item.as_ref().unwrap(), &paths);
        assert_eq!(db_paths.len(), 1);
        assert_eq!(fs::read(&db_paths[0]).unwrap(), b"ok");
        assert_eq!(
            *writes.lock().unwrap(),
            vec![(
                PasteboardContents {
                    representations: vec![Representation::Files(db_paths)],
                },
                true,
            )]
        );
    }

    #[test]
    fn progress_manager_tracks_push_session_lifecycle_and_clears_on_complete() {
        let desktop = Device::new("desktop");
        desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let progress = Arc::new(PasteSyncProgressManager::new());
        let manager = PushSessionManager::new(
            dao,
            paths,
            desktop.secure_store.secure_key_pair().clone(),
            &AppConfig::default(),
        )
        .with_progress_manager(progress.clone());

        // Construct a 2-chunk remote file so we can observe intermediate 0.5 progress before
        // the final chunk triggers finalize() and clears the progress entry.
        let mut paste = remote_file(77, "progress.bin");
        let total_size = (CHUNK_SIZE + 2) as i64;
        paste.size = total_size;
        paste.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec!["progress.bin".into()],
            [(
                "progress.bin".into(),
                FileInfoTree::File {
                    size: total_size,
                    hash: "two-chunk-hash".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        )));

        let prepared = manager.prepare(paste).unwrap();
        assert_eq!(prepared.chunk_count, 2);
        let snap = progress.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].paste_id, prepared.paste_id);
        assert_eq!(snap[0].progress, 0.0);

        manager
            .upload_chunk(
                prepared.paste_id,
                "phone",
                &prepared.session_token,
                0,
                &vec![0xAA; CHUNK_SIZE],
            )
            .unwrap();
        let snap = progress.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].progress, 0.5);

        manager
            .upload_chunk(
                prepared.paste_id,
                "phone",
                &prepared.session_token,
                1,
                b"ok",
            )
            .unwrap();
        assert!(progress.snapshot().is_empty());
        assert_eq!(
            manager.complete(prepared.paste_id, "phone", &prepared.session_token),
            Ok((Vec::new(), None))
        );
    }
}
