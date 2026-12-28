//! Content policy and storage shared by live HTTP, WebSocket and history pull.

use std::sync::Arc;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::native_formats::{
    MAX_NATIVE_FORMATS_TOTAL_BYTES, sanitize_native_formats_in_paste,
};
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::paste::{LivePasteReceipt, SqlPasteDao};

#[derive(Debug, PartialEq, Eq)]
pub enum PasteDisposition {
    Store,
    Discard,
    NeedsDownload,
}

pub use crate::protocol::non_file_limit_bytes;

pub fn classify(paste: &PasteData, max_non_file_bytes: i64) -> PasteDisposition {
    let mut files = paste
        .appear_items()
        .filter(|item| is_file_item(item))
        .peekable();
    let requires_download = paste.is_file_type() || files.peek().is_some();
    if !paste.has_valid_content() || files.any(|item| !item.is_valid()) {
        tracing::debug!(peer = %paste.app_instance_id, remote_paste_id = paste.id,
            "Discarding received paste with invalid content");
        PasteDisposition::Discard
    } else if paste
        .appear_items()
        .any(|item| !is_file_item(item) && item.size() > max_non_file_bytes)
    {
        tracing::debug!(peer = %paste.app_instance_id, remote_paste_id = paste.id, max_non_file_bytes,
            "Discarding received paste with an oversized non-file item");
        PasteDisposition::Discard
    } else if requires_download {
        PasteDisposition::NeedsDownload
    } else {
        PasteDisposition::Store
    }
}

fn is_file_item(item: &PasteItem) -> bool {
    matches!(item, PasteItem::Files(_) | PasteItem::Images(_))
}

pub fn bind_peer(paste: &mut PasteData, peer: &str) {
    if paste.app_instance_id != peer {
        tracing::warn!(
            peer,
            "Using the request peer for the received paste identity"
        );
    }
    peer.clone_into(&mut paste.app_instance_id);
    paste.remote = true;
    sanitize_native_formats_in_paste(paste, MAX_NATIVE_FORMATS_TOTAL_BYTES);
}

pub async fn store_live(
    dao: Arc<SqlPasteDao>,
    paste: PasteData,
    max_non_file_bytes: i64,
) -> Result<Option<i64>, Code> {
    store_live_with_account(dao, paste, max_non_file_bytes, None).await
}

pub(super) async fn store_live_with_account(
    dao: Arc<SqlPasteDao>,
    paste: PasteData,
    max_non_file_bytes: i64,
    active_account_id: Option<String>,
) -> Result<Option<i64>, Code> {
    let disposition = classify(&paste, max_non_file_bytes);
    if disposition == PasteDisposition::NeedsDownload {
        return Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
    }
    store_live_with_policy(
        dao,
        paste,
        disposition == PasteDisposition::Store,
        active_account_id,
    )
    .await
}

pub(super) async fn store_live_discard(
    dao: Arc<SqlPasteDao>,
    paste: PasteData,
) -> Result<(), Code> {
    store_live_with_policy(dao, paste, false, None)
        .await
        .map(drop)
}

async fn store_live_with_policy(
    dao: Arc<SqlPasteDao>,
    paste: PasteData,
    keep: bool,
    active_account_id: Option<String>,
) -> Result<Option<i64>, Code> {
    let peer = paste.app_instance_id.clone();
    match tokio::task::spawn_blocking(move || {
        dao.receive_live_paste_with_account(&paste, keep, active_account_id.as_deref())
    })
    .await
    {
        Ok(Ok(LivePasteReceipt::Accepted { local_id })) => Ok(local_id),
        Ok(Ok(LivePasteReceipt::UnknownPeer)) => Err(Code::NOT_FOUND_APP_INSTANCE_ID),
        Ok(Ok(LivePasteReceipt::ReceiveDisabled)) => Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER),
        Ok(Err(error)) => {
            tracing::warn!(peer, %error, "Failed to store live paste");
            Err(Code::SYNC_PASTE_ERROR)
        }
        Err(error) => {
            tracing::warn!(peer, %error, "Live paste worker failed");
            Err(Code::SYNC_PASTE_ERROR)
        }
    }
}
