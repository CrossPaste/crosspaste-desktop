//! Guarded paste content editing adapters over the unified storage-layer CAS editor
//! (`crosspaste_storage::paste::editor`).

use crosspaste_core::paste::PasteItem;
use crosspaste_storage::paste::SqlPasteDao;
pub use crosspaste_storage::paste::{
    EditConflictReason, EditPrecondition, GUIDE_INDEX_KEY, PasteContentPatch, PasteEditApplied,
    PasteEditRequest, UnifiedEditOutcome, apply_paste_edit, build_paste_search_content,
    rebuild_raw_collection_for_edit, strip_content_edit_extra_info, strip_guide_index,
    strip_guide_index_from_item,
};

use super::paste_service::PasteServiceError;

/// Outcome of a guarded paste content edit, matching Kotlin `PasteContentEditor.EditOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteEditOutcome {
    /// Content was saved atomically and all companion flavors + search text were updated.
    Updated,
    /// The row changed concurrently, was deleted, or is not in `LOADED` state.
    Conflict,
    /// The paste's type has no editable representation supported by this command.
    NotEditable,
    /// The edited content is invalid for this paste type.
    InvalidContent { reason: String },
}

impl From<UnifiedEditOutcome> for PasteEditOutcome {
    fn from(outcome: UnifiedEditOutcome) -> Self {
        match outcome {
            UnifiedEditOutcome::Updated(_) => Self::Updated,
            UnifiedEditOutcome::NotFound
            | UnifiedEditOutcome::Loading(_)
            | UnifiedEditOutcome::Conflict(_) => Self::Conflict,
            UnifiedEditOutcome::NotEditable { .. } => Self::NotEditable,
            UnifiedEditOutcome::InvalidContent { reason } => Self::InvalidContent { reason },
        }
    }
}

/// Raw editable payload loaded from storage for a `LOADED` text or HTML paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteEditTarget {
    Text {
        paste_id: i64,
        original_content_hash: String,
        text: String,
    },
    Html {
        paste_id: i64,
        original_content_hash: String,
        html: String,
        background_argb: Option<i32>,
    },
}

/// Loads a `LOADED` text or HTML paste for editing.
pub(crate) fn load_paste_for_edit(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
) -> Result<PasteEditTarget, PasteServiceError> {
    let paste = paste_dao
        .get_loaded_paste_data(paste_id)?
        .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
    let Some(appear) = paste.paste_appear_item.as_ref() else {
        return Err(PasteServiceError::InvalidInput(format!(
            "paste {paste_id} has no editable content"
        )));
    };

    match appear {
        PasteItem::Text(text_item) => Ok(PasteEditTarget::Text {
            paste_id: paste.id,
            original_content_hash: paste.hash,
            text: text_item.text.clone(),
        }),
        PasteItem::Html(html_item) => {
            let bg = html_item.background_color();
            Ok(PasteEditTarget::Html {
                paste_id: paste.id,
                original_content_hash: paste.hash,
                html: html_item.html.clone(),
                background_argb: (bg != 0).then_some(bg),
            })
        }
        _ => Err(PasteServiceError::InvalidInput(format!(
            "paste {paste_id} is not editable in the bubble editor"
        ))),
    }
}

/// Saves edited HTML content along with its derived plain-text companion using optimistic
/// concurrency.
#[cfg(test)]
pub(crate) fn update_paste_html_content(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_html: String,
    plain_text_companion: String,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, PasteServiceError> {
    use std::borrow::Cow;

    Ok(apply_paste_edit(
        paste_dao,
        paste_id,
        PasteEditRequest {
            content: Some(PasteContentPatch::Html {
                html: Cow::Owned(new_html),
                plain_text_companion: Some(Cow::Owned(plain_text_companion)),
            }),
            title: None,
            precondition: EditPrecondition::Hash(original_content_hash),
        },
    )?
    .into())
}
