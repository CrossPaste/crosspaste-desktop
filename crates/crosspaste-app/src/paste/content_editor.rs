//! Guarded paste content editing, ported 1:1 from Kotlin `PasteContentEditor.kt`.
//!
//! Content edits keep every stored clipboard flavor consistent:
//! - The appear item is rebuilt with the new content while preserving `identifiers` and `extraInfo`
//!   (such as user-edited title and HTML background color).
//! - Plain-text companions in `paste_collection` are re-derived via [`reader::get_text`] (or an
//!   explicit plain-text companion supplied by the HTML rich-text serializer) and dropped when the
//!   new content has no plain-text representation.
//! - Other text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped rather than left stale.
//! - Non-text companions (`Files`, `Images`) are preserved.
//! - The write uses a single old-value CAS statement (`SqlPasteDao::update_paste_content_raw_json`)
//!   keyed by `(paste_id, original_content_hash)` and the exact raw stored row snapshot, keeping
//!   CAS working on legacy Kotlin rows (e.g. string-encoded `extraInfo`) while still surfacing
//!   concurrent edits or deletions as [`PasteEditOutcome::Conflict`].

use crosspaste_core::paste::{
    ExtraInfo, PasteItem, create, paste_state, reader, search_content::create_search_content,
};
use crosspaste_storage::paste::{RawPasteSnapshot, SqlPasteDao};
use serde_json::Value;

use super::paste_service::PasteServiceError;

/// `extraInfo` key tagging built-in onboarding guide cards so locale switches can refresh
/// unmodified cards without overwriting user edits.
pub const GUIDE_INDEX_KEY: &str = "guideIndex";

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

/// Returns a cloned `ExtraInfo` with `guideIndex` stripped so user-edited guide cards are never
/// overwritten by subsequent locale refreshes.
pub fn strip_guide_index(extra_info: Option<&ExtraInfo>) -> Option<ExtraInfo> {
    let mut map = extra_info?.clone();
    map.remove(GUIDE_INDEX_KEY);
    (!map.is_empty()).then_some(map)
}

/// Removes `guideIndex` in-place from a `PasteItem`'s `extraInfo` (clearing `extra_info` to `None`
/// if no other keys remain).
pub fn strip_guide_index_from_item(item: &mut PasteItem) {
    let slot = match item {
        PasteItem::Color(i) => &mut i.extra_info,
        PasteItem::Files(i) | PasteItem::Images(i) => &mut i.extra_info,
        PasteItem::Html(i) => &mut i.extra_info,
        PasteItem::Rtf(i) => &mut i.extra_info,
        PasteItem::Text(i) => &mut i.extra_info,
        PasteItem::Url(i) => &mut i.extra_info,
    };
    if let Some(map) = slot.as_mut() {
        map.remove(GUIDE_INDEX_KEY);
        if map.is_empty() {
            *slot = None;
        }
    }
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

/// Saves edited plain-text content for a `Text` paste using optimistic concurrency.
pub(crate) fn update_paste_text_content(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_text: String,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, PasteServiceError> {
    if new_text.is_empty() {
        return Ok(PasteEditOutcome::InvalidContent {
            reason: "text content cannot be empty".into(),
        });
    }
    let Some(snapshot) = paste_dao.get_no_delete_paste_snapshot(paste_id)? else {
        return Ok(PasteEditOutcome::Conflict);
    };
    if snapshot.paste.paste_state != paste_state::LOADED
        || snapshot.paste.hash != original_content_hash
    {
        return Ok(PasteEditOutcome::Conflict);
    }
    let Some(main_item) = snapshot.paste.paste_appear_item.as_ref() else {
        return Ok(PasteEditOutcome::NotEditable);
    };
    let PasteItem::Text(text_item) = main_item else {
        return Ok(PasteEditOutcome::NotEditable);
    };

    let new_main = PasteItem::Text(create::text(
        text_item.identifiers.clone(),
        new_text,
        strip_guide_index(text_item.extra_info.as_ref()),
    ));
    apply_edit(
        paste_dao,
        &snapshot,
        main_item,
        new_main,
        None,
        original_content_hash,
    )
}

/// Saves edited HTML content along with its derived plain-text companion using optimistic
/// concurrency.
pub(crate) fn update_paste_html_content(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_html: String,
    plain_text_companion: String,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, PasteServiceError> {
    let Some(snapshot) = paste_dao.get_no_delete_paste_snapshot(paste_id)? else {
        return Ok(PasteEditOutcome::Conflict);
    };
    if snapshot.paste.paste_state != paste_state::LOADED
        || snapshot.paste.hash != original_content_hash
    {
        return Ok(PasteEditOutcome::Conflict);
    }
    let Some(main_item) = snapshot.paste.paste_appear_item.as_ref() else {
        return Ok(PasteEditOutcome::NotEditable);
    };
    let PasteItem::Html(html_item) = main_item else {
        return Ok(PasteEditOutcome::NotEditable);
    };

    let new_main = PasteItem::Html(create::html(
        html_item.identifiers.clone(),
        new_html,
        strip_guide_index(html_item.extra_info.as_ref()),
    ));
    apply_edit(
        paste_dao,
        &snapshot,
        main_item,
        new_main,
        Some(plain_text_companion),
        original_content_hash,
    )
}

/// Recolors a `Color` paste using optimistic concurrency (matching Kotlin
/// `PasteContentEditor.updateColor`), rebuilding its derived plain-text companion (`#RRGGBBAA`)
/// and FTS search content while preserving `identifiers` and `extraInfo`.
pub(crate) fn update_paste_color(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_color_argb: i32,
    original_color_argb: i32,
) -> Result<PasteEditOutcome, PasteServiceError> {
    let Some(snapshot) = paste_dao.get_no_delete_paste_snapshot(paste_id)? else {
        return Ok(PasteEditOutcome::Conflict);
    };
    if snapshot.paste.paste_state != paste_state::LOADED {
        return Ok(PasteEditOutcome::Conflict);
    }
    let Some(main_item) = snapshot.paste.paste_appear_item.as_ref() else {
        return Ok(PasteEditOutcome::NotEditable);
    };
    let PasteItem::Color(color_item) = main_item else {
        return Ok(PasteEditOutcome::NotEditable);
    };
    if color_item.color != original_color_argb {
        return Ok(PasteEditOutcome::Conflict);
    }

    let new_main = PasteItem::Color(create::color(
        color_item.identifiers.clone(),
        new_color_argb,
        strip_guide_index(color_item.extra_info.as_ref()),
    ));
    let expected_hash = snapshot.paste.hash.clone();
    apply_edit(
        paste_dao,
        &snapshot,
        main_item,
        new_main,
        None,
        &expected_hash,
    )
}

/// Rebuilds a stored `pasteCollection` JSON array element-by-element after an in-place content
/// edit: plain-text companions are re-derived from `derived_text` (or dropped when empty), stale
/// text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped, file/image companions are
/// kept intact, and unknown/undecodable companion entries are preserved verbatim so newer formats
/// survive edits. Returns `None` if `raw_collection` is not a valid JSON array.
pub(crate) fn rebuild_raw_collection_for_edit(
    raw_collection: &str,
    derived_text: &str,
) -> Option<(String, i64)> {
    let raw_entries = serde_json::from_str::<Vec<Value>>(raw_collection).ok()?;
    let mut new_raw_entries: Vec<Value> = Vec::with_capacity(raw_entries.len());
    let mut companions_size_delta: i64 = 0;

    for entry in raw_entries {
        match entry.as_str().and_then(PasteItem::from_stored_json) {
            Some(PasteItem::Text(text_item)) => {
                if !derived_text.is_empty() {
                    let rebuilt = PasteItem::Text(create::text(
                        text_item.identifiers.clone(),
                        derived_text.to_owned(),
                        text_item.extra_info.clone(),
                    ));
                    companions_size_delta += rebuilt.size() - text_item.size;
                    new_raw_entries.push(Value::String(rebuilt.to_stored_json()));
                } else {
                    companions_size_delta -= text_item.size;
                }
            }
            // Drop underivable text-like flavors rather than leaving stale copies.
            Some(
                item @ (PasteItem::Html(_)
                | PasteItem::Rtf(_)
                | PasteItem::Url(_)
                | PasteItem::Color(_)),
            ) => {
                companions_size_delta -= item.size();
            }
            // Keep non-text companions untouched in their original stored representation.
            Some(PasteItem::Files(_) | PasteItem::Images(_)) => {
                new_raw_entries.push(entry);
            }
            // Preserve unknown/undecodable companion entries verbatim so newer formats survive.
            None => {
                new_raw_entries.push(entry);
            }
        }
    }

    Some((
        Value::Array(new_raw_entries).to_string(),
        companions_size_delta,
    ))
}

fn apply_edit(
    paste_dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    new_main: PasteItem,
    derived_text_override: Option<String>,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, PasteServiceError> {
    let paste = &snapshot.paste;
    let derived_text = derived_text_override.unwrap_or_else(|| reader::get_text(&new_main));

    // Refuse to overwrite if the stored collection is not a valid JSON array.
    let Some((new_collection_json, companions_size_delta)) =
        rebuild_raw_collection_for_edit(&snapshot.raw_collection, &derived_text)
    else {
        return Ok(PasteEditOutcome::Conflict);
    };

    let added_size = (new_main.size() - main_item.size()) + companions_size_delta;

    let mut search_parts: Vec<String> = Vec::new();
    if let Some(title) = new_main.user_edit_name() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            search_parts.push(trimmed.to_owned());
        }
    }
    if let Some(body) = reader::get_search_content(&new_main) {
        search_parts.push(body);
    }
    let search_refs: Vec<&str> = search_parts.iter().map(String::as_str).collect();
    let search_content = create_search_content(paste.source.as_deref(), search_refs);

    let applied = paste_dao.update_paste_content_raw_json(
        snapshot,
        &new_main,
        &new_collection_json,
        &search_content,
        added_size,
        original_content_hash,
    )?;

    if applied {
        Ok(PasteEditOutcome::Updated)
    } else {
        Ok(PasteEditOutcome::Conflict)
    }
}
