//! Content policy and storage shared by live HTTP, WebSocket and history pull.

use std::sync::Arc;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::native_formats::{
    MAX_NATIVE_FORMATS_TOTAL_BYTES, sanitize_native_formats_in_paste,
    sanitize_native_formats_in_paste_with_non_file_limit,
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

/// Removes un-downloadable `Files` / `Images` companion items from `paste_collection` on non-file
/// pastes (`!paste.is_file_type()`), recomputing `paste.size` when any companions were stripped.
///
/// Office, WPS, and iWork clipboard copies commonly yield an `Html` or `Rtf` primary item
/// (carrying `nativeFormats` in `extraInfo`) alongside a companion `Images` item referencing a
/// sender-local PNG/HEIC file. Non-file sync and pull routes transmit JSON only and never serve
/// companion binary chunks, so stripping those companion file items preserves live sync, manual
/// sync, history pull, and wire compatibility while the sender keeps the companion image locally.
pub fn strip_unsyncable_file_companions(paste: &mut PasteData) -> bool {
    if paste.is_file_type() {
        return false;
    }
    let before = paste.paste_collection.paste_items.len();
    paste
        .paste_collection
        .paste_items
        .retain(|item| !is_file_item(item));
    if paste.paste_collection.paste_items.len() == before {
        return false;
    }
    paste.size = paste
        .appear_items()
        .fold(0i64, |acc, item| acc.saturating_add(item.size().max(0)));
    true
}

pub fn bind_peer(paste: &mut PasteData, peer: &str) {
    bind_peer_identity(paste, peer);
    sanitize_native_formats_in_paste(paste, MAX_NATIVE_FORMATS_TOTAL_BYTES);
}

pub fn bind_peer_with_limit(paste: &mut PasteData, peer: &str, max_non_file_bytes: i64) {
    bind_peer_identity(paste, peer);
    sanitize_native_formats_in_paste_with_non_file_limit(paste, max_non_file_bytes);
}

pub fn bind_peer_identity(paste: &mut PasteData, peer: &str) {
    if paste.app_instance_id != peer {
        tracing::warn!(
            peer,
            "Using the request peer for the received paste identity"
        );
    }
    peer.clone_into(&mut paste.app_instance_id);
    paste.remote = true;
}

pub async fn store_live(
    dao: Arc<SqlPasteDao>,
    mut paste: PasteData,
    max_non_file_bytes: i64,
) -> Result<Option<i64>, Code> {
    strip_unsyncable_file_companions(&mut paste);
    sanitize_native_formats_in_paste_with_non_file_limit(&mut paste, max_non_file_bytes);
    store_live_sanitized(dao, paste, max_non_file_bytes).await
}

pub(crate) async fn store_live_sanitized(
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

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::native_formats::{
        NativeFormatEntry, decode_native_formats, encode_native_formats, format_ids,
    };
    use crosspaste_core::paste::{PasteCollection, PasteType, create};

    use super::*;

    #[test]
    fn bind_peer_with_limit_strips_companions_and_clamps_non_file_native_budget() {
        let encoded = encode_native_formats(
            &[
                NativeFormatEntry {
                    id: format_ids::OFFICE_GVML.to_owned(),
                    data: vec![7u8; 32],
                },
                NativeFormatEntry {
                    id: format_ids::OFFICE_ART_TEXT.to_owned(),
                    data: vec![8u8; 64],
                },
            ],
            MAX_NATIVE_FORMATS_TOTAL_BYTES,
        )
        .unwrap();

        let mut primary = PasteItem::Html(create::html(vec![], "a".repeat(40), None));
        primary.set_native_formats(encoded.clone());
        let mut companion = PasteItem::Text(create::text(vec![], "companion".into(), None));
        companion.set_native_formats(encoded);

        let mut paste = PasteData {
            id: 1,
            paste_type: PasteType::HTML.code,
            paste_appear_item: Some(primary),
            paste_collection: PasteCollection {
                paste_items: vec![companion],
            },
            ..PasteData::default()
        };

        bind_peer_with_limit(&mut paste, "peer-a", 100);
        assert_eq!(paste.app_instance_id, "peer-a");
        assert!(paste.remote);
        assert_eq!(
            decode_native_formats(paste.paste_appear_item.as_ref().unwrap().extra_info()),
            vec![NativeFormatEntry {
                id: format_ids::OFFICE_GVML.to_owned(),
                data: vec![7u8; 32],
            }]
        );
        assert!(paste.paste_collection.paste_items[0].extra_info().is_none());
    }

    #[test]
    fn strip_unsyncable_file_companions_drops_companion_images_from_mixed_office_paste() {
        let encoded = encode_native_formats(
            &[NativeFormatEntry {
                id: format_ids::OFFICE_GVML.to_owned(),
                data: vec![1, 2, 3, 4],
            }],
            MAX_NATIVE_FORMATS_TOTAL_BYTES,
        )
        .unwrap();
        let mut primary = PasteItem::Html(create::html(vec![], "<table></table>".into(), None));
        primary.set_native_formats(encoded);
        let companion_text = PasteItem::Text(create::text(vec![], "cell".into(), None));
        let companion_image = PasteItem::Images(create::files(
            vec![],
            None,
            vec!["app/1/preview.png".into()],
            indexmap::IndexMap::from([(
                "preview.png".into(),
                crosspaste_core::paste::FileInfoTree::File {
                    size: 4096,
                    hash: "img-hash".into(),
                },
            )]),
            None,
        ));
        let mut paste = PasteData {
            id: 7,
            paste_type: PasteType::HTML.code,
            paste_appear_item: Some(primary),
            paste_collection: PasteCollection {
                paste_items: vec![companion_image, companion_text],
            },
            size: 15 + 4 + 4096,
            ..PasteData::default()
        };

        assert_eq!(
            classify(&paste, 1024 * 1024),
            PasteDisposition::NeedsDownload
        );
        assert!(strip_unsyncable_file_companions(&mut paste));
        assert_eq!(paste.paste_collection.paste_items.len(), 1);
        assert!(matches!(
            paste.paste_collection.paste_items[0],
            PasteItem::Text(_)
        ));
        assert_eq!(paste.size, 15 + 4);
        assert_eq!(classify(&paste, 1024 * 1024), PasteDisposition::Store);
        assert!(
            !decode_native_formats(paste.paste_appear_item.as_ref().unwrap().extra_info())
                .is_empty()
        );
    }
}
