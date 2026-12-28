//! Production [`RemoteIngestGuard`] enforcing cross-channel `CloudTombstoneEntity` interception
//! and `LOADED` `pasteUuid` deduplication across every LAN and Cloud ingress path and file
//! finalization transaction.

use std::sync::{Arc, OnceLock, Weak};

use crosspaste_core::paste::{PasteData, SameUuidConflictAction, paste_state};
use crosspaste_storage::cloud::SqlCloudSyncStore;
use crosspaste_storage::paste::SqlPasteDao;

use crate::account::{CloudSession, ProvisionalCloudDeleteStore};
use crate::sync::cloud::blob_download::CloudBlobDownloadManager;
use crate::sync::remote_paste_ingest::{
    RemoteIngestDecision, RemoteIngestGuard, RemoteOrigin, RemoteSuppressReason,
};

/// Cross-channel ingest guard backed by `CloudTombstoneEntity`, [`ProvisionalCloudDeleteStore`],
/// [`SqlPasteDao`], and optional [`CloudBlobDownloadManager`] for failed LAN receive takeover.
pub struct CloudRemoteIngestGuard {
    cloud_session: Arc<CloudSession>,
    paste_dao: Arc<SqlPasteDao>,
    cloud_sync_store: Arc<SqlCloudSyncStore>,
    provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
    blob_download_manager: OnceLock<Weak<CloudBlobDownloadManager>>,
}

impl CloudRemoteIngestGuard {
    pub fn new(
        cloud_session: Arc<CloudSession>,
        paste_dao: Arc<SqlPasteDao>,
        cloud_sync_store: Arc<SqlCloudSyncStore>,
        provisional_delete_store: Option<Arc<dyn ProvisionalCloudDeleteStore>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cloud_session,
            paste_dao,
            cloud_sync_store,
            provisional_delete_store,
            blob_download_manager: OnceLock::new(),
        })
    }

    /// Attaches [`CloudBlobDownloadManager`] via a weak reference (avoiding an `Arc` reference
    /// cycle with [`crate::sync::remote_paste_ingest::RemotePasteIngest`]) so failed or
    /// startup-discarded LAN `LOADING` file receives automatically trigger R2 cloud fallback.
    pub fn attach_blob_download_manager(&self, manager: Arc<CloudBlobDownloadManager>) {
        let _ = self.blob_download_manager.set(Arc::downgrade(&manager));
    }

    fn resolve_account_id(&self, origin: &RemoteOrigin) -> Option<String> {
        match origin {
            RemoteOrigin::Cloud { account_id, .. } => {
                let trimmed = account_id.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            RemoteOrigin::Lan { .. } => self.cloud_session.current_account_id(),
        }
    }

    fn is_tombstoned(&self, account_id: &str, paste_uuid: &str) -> bool {
        if self
            .provisional_delete_store
            .as_ref()
            .is_some_and(|store| store.contains(account_id, paste_uuid))
        {
            return true;
        }
        self.cloud_sync_store
            .tombstones()
            .exists(account_id, paste_uuid)
            .unwrap_or(false)
    }
}

impl RemoteIngestGuard for CloudRemoteIngestGuard {
    fn active_account_id(&self) -> Option<String> {
        self.cloud_session.current_account_id()
    }

    fn check_before_ingest(
        &self,
        paste: &PasteData,
        origin: &RemoteOrigin,
    ) -> RemoteIngestDecision {
        let paste_uuid = paste.paste_uuid.trim();
        if paste_uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(paste_uuid) {
            return RemoteIngestDecision::Allow;
        }
        if let Some(account_id) = self.resolve_account_id(origin) {
            if self.is_tombstoned(&account_id, paste_uuid) {
                return RemoteIngestDecision::Suppress(RemoteSuppressReason::Tombstoned);
            }
            if let Ok(Some(existing)) = self.paste_dao.get_loaded_paste_data_by_uuid(paste_uuid)
                && existing.paste_state == paste_state::LOADED
            {
                if paste.classify_same_uuid_loaded(&existing) == SameUuidConflictAction::Suppress {
                    return RemoteIngestDecision::Suppress(
                        RemoteSuppressReason::DuplicatePasteUuid,
                    );
                }
                return RemoteIngestDecision::Allow;
            }
        }
        if !paste.is_file_type()
            && let Ok(Some(max_rev)) = self
                .paste_dao
                .get_forked_remote_max_revision(&paste.app_instance_id, paste_uuid)
            && paste.content_revision() <= max_rev
        {
            return RemoteIngestDecision::Suppress(RemoteSuppressReason::DuplicatePasteUuid);
        }
        RemoteIngestDecision::Allow
    }

    fn check_before_file_finalize(
        &self,
        local_paste_id: i64,
        origin: &RemoteOrigin,
    ) -> RemoteIngestDecision {
        let Ok(Some(local_paste)) = self.paste_dao.get_no_delete_paste_data(local_paste_id) else {
            return RemoteIngestDecision::Suppress(RemoteSuppressReason::Tombstoned);
        };
        let paste_uuid = local_paste.paste_uuid.trim();
        if paste_uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(paste_uuid) {
            return RemoteIngestDecision::Allow;
        }
        let Some(account_id) = self.resolve_account_id(origin) else {
            return RemoteIngestDecision::Allow;
        };
        if self.is_tombstoned(&account_id, paste_uuid) {
            return RemoteIngestDecision::Suppress(RemoteSuppressReason::Tombstoned);
        }
        if let Ok(Some(existing)) = self.paste_dao.get_loaded_paste_data_by_uuid(paste_uuid)
            && existing.id != local_paste_id
            && existing.paste_state == paste_state::LOADED
            && !existing.is_cloud_original_pending()
        {
            return RemoteIngestDecision::Suppress(RemoteSuppressReason::DuplicatePasteUuid);
        }
        RemoteIngestDecision::Allow
    }

    fn on_lan_file_receive_failed(&self, local_paste_id: i64, paste_uuid: Option<&str>) {
        if let Some(manager) = self.blob_download_manager.get().and_then(Weak::upgrade) {
            manager.trigger_takeover_from_failed_lan_receive(local_paste_id, paste_uuid);
        }
    }

    fn on_cloud_clipboard_write(&self, origin: &RemoteOrigin) {
        if let RemoteOrigin::Cloud {
            account_id, seq, ..
        } = origin
            && let Some(manager) = self.blob_download_manager.get().and_then(Weak::upgrade)
        {
            manager.record_clipboard_eligible_seq(account_id, *seq);
        }
    }
}
