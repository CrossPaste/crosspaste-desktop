//! Reactive transfer progress and structured quota/limit/subscription error state for CrossPaste
//! Cloud media & file sync, exposed for desktop UI shells and notifications.

use std::collections::BTreeMap;

use tokio::sync::{broadcast, watch};

use crate::sync::cloud::folder_archive::CloudArchiveErrorReason;

const NOTICE_CHANNEL_CAPACITY: usize = 64;
const MAX_RECENT_NOTICES: usize = 32;

/// Direction of an active R2 blob transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudTransferDirection {
    Upload,
    Download,
}

/// Live byte-level transfer progress for one cloud item (`pasteUuid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudTransferProgress {
    pub paste_uuid: String,
    pub local_paste_id: Option<i64>,
    pub direction: CloudTransferDirection,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
}

impl CloudTransferProgress {
    pub fn fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            ((self.bytes_transferred as f64) / (self.total_bytes as f64)).clamp(0.0, 1.0) as f32
        }
    }
}

/// Structured user-facing cloud sync error/notice for UI toasts, banners, and paste cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudSyncNotice {
    /// Server rejected upload with HTTP `413 quota_exceeded` (storage or daily Fair Use cap).
    QuotaExceeded {
        paste_uuid: String,
        message: Option<String>,
    },
    /// Server rejected sync with HTTP `402 subscription_required`.
    SubscriptionRequired {
        paste_uuid: String,
        message: Option<String>,
    },
    /// Non-file content (Text/URL/HTML/RTF/Color) exceeded the 2 MiB cloud item ceiling.
    ContentTooLarge {
        paste_uuid: String,
        actual_bytes: i64,
        max_bytes: i64,
    },
    /// An in-place edit of an already-synced inline item exceeded the 64 KiB inline manifest limit.
    EditedInlineContentTooLarge {
        paste_uuid: String,
        actual_bytes: i64,
        max_bytes: i64,
    },
    /// Image exceeded the 25 MiB cloud image ceiling (or server `quota.maxItemBytes`).
    ImageTooLarge {
        paste_uuid: String,
        actual_bytes: i64,
        max_bytes: i64,
    },
    /// File or archive exceeded the 100 MiB cloud file ceiling (or server `quota.maxItemBytes`).
    FileTooLarge {
        paste_uuid: String,
        actual_bytes: i64,
        max_bytes: i64,
    },
    /// Folder archive failed validation (> 200 files, > 100 MiB, symlink rejected, zip bomb, etc.).
    FolderLimitExceeded {
        paste_uuid: String,
        reason: CloudArchiveErrorReason,
        detail: String,
    },
}

impl CloudSyncNotice {
    pub fn paste_uuid(&self) -> &str {
        match self {
            Self::QuotaExceeded { paste_uuid, .. }
            | Self::SubscriptionRequired { paste_uuid, .. }
            | Self::ContentTooLarge { paste_uuid, .. }
            | Self::EditedInlineContentTooLarge { paste_uuid, .. }
            | Self::ImageTooLarge { paste_uuid, .. }
            | Self::FileTooLarge { paste_uuid, .. }
            | Self::FolderLimitExceeded { paste_uuid, .. } => paste_uuid,
        }
    }

    /// Stable machine-readable error code for structured UI/telemetry handling.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::QuotaExceeded { .. } => "quota_exceeded",
            Self::SubscriptionRequired { .. } => "subscription_required",
            Self::ContentTooLarge { .. } => "content_too_large",
            Self::EditedInlineContentTooLarge { .. } => "edited_inline_content_too_large",
            Self::ImageTooLarge { .. } => "image_too_large",
            Self::FileTooLarge { .. } => "file_too_large",
            Self::FolderLimitExceeded { .. } => "folder_limit_exceeded",
        }
    }

    /// Localization key in `crates/crosspaste-ui-core/i18n/*/desktop.ftl`.
    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::QuotaExceeded { .. } => "cloud_quota_exceeded",
            Self::SubscriptionRequired { .. } => "cloud_subscription_required",
            Self::ContentTooLarge { .. } => "cloud_limit_content_too_large",
            Self::EditedInlineContentTooLarge { .. } => "cloud_limit_edited_inline_too_large",
            Self::ImageTooLarge { .. } => "cloud_limit_image_too_large",
            Self::FileTooLarge { .. } => "cloud_limit_file_too_large",
            Self::FolderLimitExceeded { .. } => "cloud_limit_folder_exceeded",
        }
    }
}

/// Snapshot of active cloud blob transfers, per-item download failures, and structured notices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudTransferStateSnapshot {
    pub active_transfers: BTreeMap<String, CloudTransferProgress>,
    pub failed_downloads: BTreeMap<String, String>,
    pub failed_uploads: BTreeMap<String, CloudSyncNotice>,
    pub last_notice: Option<CloudSyncNotice>,
    pub recent_notices: Vec<CloudSyncNotice>,
}

/// Observable in-memory tracker shared across `CloudOutbox`, `CloudBlobDownloadManager`,
/// `CloudSyncCoordinator`, and `crosspaste-ui-core` `AppHost`.
pub struct CloudTransferStateTracker {
    state_tx: watch::Sender<CloudTransferStateSnapshot>,
    notice_tx: broadcast::Sender<CloudSyncNotice>,
}

impl Default for CloudTransferStateTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl CloudTransferStateTracker {
    pub fn new() -> Self {
        let (state_tx, _) = watch::channel(CloudTransferStateSnapshot::default());
        let (notice_tx, _) = broadcast::channel(NOTICE_CHANNEL_CAPACITY);
        Self {
            state_tx,
            notice_tx,
        }
    }

    pub fn snapshot(&self) -> CloudTransferStateSnapshot {
        self.state_tx.borrow().clone()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<CloudTransferStateSnapshot> {
        self.state_tx.subscribe()
    }

    pub fn subscribe_notices(&self) -> broadcast::Receiver<CloudSyncNotice> {
        self.notice_tx.subscribe()
    }

    pub fn report_progress(
        &self,
        paste_uuid: &str,
        local_paste_id: Option<i64>,
        direction: CloudTransferDirection,
        bytes_transferred: u64,
        total_bytes: u64,
    ) {
        if paste_uuid.trim().is_empty() {
            return;
        }
        let key = paste_uuid.to_owned();
        self.state_tx.send_modify(|state| {
            state.active_transfers.insert(
                key.clone(),
                CloudTransferProgress {
                    paste_uuid: key.clone(),
                    local_paste_id,
                    direction,
                    bytes_transferred,
                    total_bytes,
                },
            );
            match direction {
                CloudTransferDirection::Upload => {
                    state.failed_uploads.remove(&key);
                }
                CloudTransferDirection::Download => {
                    state.failed_downloads.remove(&key);
                }
            }
        });
    }

    pub fn finish_transfer(&self, paste_uuid: &str) {
        if paste_uuid.trim().is_empty() {
            return;
        }
        self.state_tx.send_modify(|state| {
            state.active_transfers.remove(paste_uuid);
        });
    }

    pub fn mark_download_failed(&self, paste_uuid: &str, reason: impl Into<String>) {
        if paste_uuid.trim().is_empty() {
            return;
        }
        let key = paste_uuid.to_owned();
        let reason = reason.into();
        self.state_tx.send_modify(|state| {
            state.failed_downloads.insert(key, reason);
        });
    }

    pub fn clear_failed_download(&self, paste_uuid: &str) {
        if paste_uuid.trim().is_empty() {
            return;
        }
        self.state_tx.send_modify(|state| {
            state.failed_downloads.remove(paste_uuid);
        });
    }

    pub fn emit_notice(&self, notice: CloudSyncNotice) {
        self.state_tx.send_modify(|state| {
            let uuid = notice.paste_uuid();
            if !uuid.is_empty() {
                state.failed_uploads.insert(uuid.to_owned(), notice.clone());
            }
            state.last_notice = Some(notice.clone());
            state.recent_notices.push(notice.clone());
            if state.recent_notices.len() > MAX_RECENT_NOTICES {
                let overflow = state.recent_notices.len() - MAX_RECENT_NOTICES;
                state.recent_notices.drain(0..overflow);
            }
        });
        let _ = self.notice_tx.send(notice);
    }

    pub fn clear_all(&self) {
        self.state_tx.send_modify(|state| {
            state.active_transfers.clear();
            state.failed_downloads.clear();
            state.failed_uploads.clear();
            state.last_notice = None;
            state.recent_notices.clear();
        });
    }
}
