//! CrossPaste Cloud clipboard sync runtime (`CloudOutbox`, `CloudListener`,
//! `CloudBlobDownloadManager`, `CloudFolderArchive`, `CloudImageThumbnailEncoder`,
//! `CloudTransferStateTracker`, `CloudRemoteIngestGuard`, `CloudSyncCoordinator`, and
//! [`CloudSyncOutboundBridge`]).

pub mod blob_download;
pub mod bridge;
pub mod coordinator;
pub mod folder_archive;
pub mod ingest_guard;
pub mod listener;
pub mod outbox;
pub mod state;
pub mod thumbnail;

pub use blob_download::{
    CloudBlobDownloadConfig, CloudBlobDownloadManager, CloudBlobDownloadOutcome,
};
pub use bridge::{CloudEnqueueOutcome, CloudSyncOutboundBridge, NoOpCloudSyncOutboundBridge};
pub use coordinator::CloudSyncCoordinator;
pub use folder_archive::{
    CloudArchiveError, CloudArchiveErrorReason, CloudFolderArchiveExtractResult,
    CloudFolderArchivePackResult, IGNORED_ARCHIVE_NAMES, MAX_FOLDER_ARCHIVE_BYTES,
    MAX_FOLDER_ARCHIVE_FILES,
};
pub use ingest_guard::CloudRemoteIngestGuard;
pub use listener::{CloudListener, CloudListenerConfig};
pub use outbox::{CloudOutbox, CloudOutboxConfig, CloudOutboxMediaDeps};
pub use state::{
    CloudSyncNotice, CloudTransferDirection, CloudTransferProgress, CloudTransferStateSnapshot,
    CloudTransferStateTracker,
};
pub use thumbnail::{
    CLOUD_THUMB_FILE_PREFIX, CLOUD_THUMB_JPG_NAME, CloudImageThumbnailEncoder,
    DEFAULT_THUMBNAIL_MAX_BYTES, DEFAULT_THUMBNAIL_MAX_DIMENSION,
    DesktopCloudImageThumbnailEncoder, NoOpCloudImageThumbnailEncoder, is_cloud_thumb_file_name,
    thumbnail_file_name_for_bytes,
};
