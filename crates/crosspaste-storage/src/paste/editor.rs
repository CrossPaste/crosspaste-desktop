//! Unified guarded in-place paste editor shared across `crosspaste-app` (GUI bubble/color/title
//! editors, CLI `/cli/paste/{id}`) and `crosspaste-mcp` (`edit_paste_item`).
//!
//! Content edits keep every stored clipboard flavor consistent:
//! - The appear item is rebuilt with the new content while preserving `identifiers` and `extraInfo`
//!   (such as user-edited title and HTML background color), stripping `guideIndex` and stale
//!   `nativeFormats`, and clearing stale URL page title / marketing path when a URL changes.
//! - Plain-text companions in `paste_collection` are re-derived via [`reader::get_text`] (or an
//!   explicit plain-text companion supplied by the HTML rich-text serializer) and dropped when the
//!   new content has no plain-text representation.
//! - Other text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped rather than left stale.
//! - Non-text companions (`Files`, `Images`) and unknown future companion entries are preserved.
//! - The write uses a single old-value CAS statement against the exact raw stored row snapshot
//!   (`SqlPasteDao::update_paste_content_raw_json` / `update_paste_appear_item_if_unchanged_raw`),
//!   preserving compatibility with legacy Kotlin rows (e.g. string-encoded `extraInfo`) while
//!   surfacing concurrent edits or deletions as [`UnifiedEditOutcome::Conflict`].
//! - When a URL paste's URL actually changes, stale cached OpenGraph rendering files are removed
//!   after the CAS update succeeds.

use std::borrow::Cow;

use crosspaste_core::html::get_html_text;
use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{
    ExtraInfo, PasteData, PasteItem, UrlPasteItem, create, paste_state, properties, reader,
};
use rusqlite::Result;
use serde_json::Value;

use crate::paste::files::clear_rendering_files;
use crate::paste::{RawPasteSnapshot, SqlPasteDao};

/// `extraInfo` key tagging built-in onboarding guide cards so locale switches can refresh
/// unmodified cards without overwriting user edits.
pub const GUIDE_INDEX_KEY: &str = "guideIndex";

/// Optimistic concurrency precondition for an in-place paste edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPrecondition<'a> {
    /// CAS only against the exact raw row columns read from SQLite at edit start.
    None,
    /// Require the stored row's `hash` to match this expected content hash.
    Hash(&'a str),
    /// Require a `Color` paste's stored ARGB value to match this original color.
    ColorArgb(i32),
}

/// Content mutation payload for an in-place paste edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteContentPatch<'a> {
    /// Edit a `Text` paste with explicit plain text (must be non-empty).
    Text(Cow<'a, str>),
    /// Edit an `Html` paste with explicit HTML and an optional caller-derived plain-text companion
    /// (supplied by the rich-text bubble editor). When `plain_text_companion` is `None`, HTML text
    /// extraction is validated before saving.
    Html {
        html: Cow<'a, str>,
        plain_text_companion: Option<Cow<'a, str>>,
    },
    /// Recolor a `Color` paste directly with a validated ARGB integer.
    ColorArgb(i32),
    /// Edit any text-editable paste (`Text`, `Html`, `Rtf`, `Url`, `Color`) from raw string input,
    /// validating and parsing according to the stored item's type (`color_parser::to_color`,
    /// `is_valid_url`, HTML extractable text, RTF `{\rtf` prefix).
    Auto(Cow<'a, str>),
}

/// Unified in-place edit request supporting content edits, title edits, or both atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteEditRequest<'a> {
    pub content: Option<PasteContentPatch<'a>>,
    pub title: Option<&'a str>,
    pub precondition: EditPrecondition<'a>,
}

/// Details of a committed in-place paste edit.
#[derive(Debug, Clone, PartialEq)]
pub struct PasteEditApplied {
    pub paste_id: i64,
    pub type_name: &'static str,
    pub new_item: Box<PasteItem>,
    pub new_hash: String,
    pub url_changed: bool,
}

/// Why an optimistic CAS edit was rejected as a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditConflictReason {
    /// Caller-supplied `expected_hash` or `original_color_argb` no longer matched the stored row.
    PreconditionMismatch,
    /// Another writer modified or deleted the row between snapshot read and CAS update.
    ConcurrentModification,
    /// Stored `pasteCollection` is not a valid JSON array and cannot be safely rewritten.
    CorruptCollection,
}

/// Rich outcome of a guarded in-place paste edit.
#[derive(Debug, Clone, PartialEq)]
pub enum UnifiedEditOutcome {
    Updated(PasteEditApplied),
    NotFound,
    Loading(Box<PasteData>),
    Conflict(EditConflictReason),
    NotEditable { type_name: &'static str },
    InvalidContent { reason: String },
}

/// Returns a cloned `ExtraInfo` with `guideIndex` stripped so user-edited guide cards are never
/// overwritten by subsequent locale refreshes.
pub fn strip_guide_index(extra_info: Option<&ExtraInfo>) -> Option<ExtraInfo> {
    let mut map = extra_info?.clone();
    map.remove(GUIDE_INDEX_KEY);
    (!map.is_empty()).then_some(map)
}

/// Returns a cloned `ExtraInfo` with both `guideIndex` and preserved `nativeFormats` stripped
/// when a paste's content is edited in-place, so edited text/HTML never replays stale pre-edit
/// Office/WPS/iWork clipboard payloads.
pub fn strip_content_edit_extra_info(extra_info: Option<&ExtraInfo>) -> Option<ExtraInfo> {
    let mut map = extra_info?.clone();
    map.remove(GUIDE_INDEX_KEY);
    map.remove(properties::NATIVE_FORMATS);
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

/// Builds the FTS search content string for an edited paste item, combining URL page title,
/// user-edited display title, and extracted body search text.
pub fn build_paste_search_content(source: Option<&str>, item: &PasteItem) -> String {
    let mut search_parts: Vec<String> = Vec::new();
    if let PasteItem::Url(url_item) = item
        && let Some(title) = url_item.title()
        && !title.is_empty()
    {
        search_parts.push(title);
    }
    if let Some(title) = item.user_edit_name() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            search_parts.push(trimmed.to_owned());
        }
    }
    if let Some(body) = reader::get_search_content(item) {
        search_parts.push(body);
    }
    let search_refs: Vec<&str> = search_parts.iter().map(String::as_str).collect();
    create_search_content(source, search_refs)
}

/// Rebuilds a stored `pasteCollection` JSON array element-by-element after an in-place content
/// edit: plain-text companions are re-derived from `derived_text` (or dropped when empty), stale
/// text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped, file/image companions are
/// kept intact, and unknown/undecodable companion entries are preserved verbatim so newer formats
/// survive edits. Returns `None` if `raw_collection` is not a valid JSON array.
pub fn rebuild_raw_collection_for_edit(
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
                        strip_content_edit_extra_info(text_item.extra_info.as_ref()),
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

/// Applies a guarded in-place content and/or title edit to a loaded paste row using raw-JSON
/// optimistic concurrency control, and clears stale URL rendering cache files when a URL changes.
pub fn apply_paste_edit(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    request: PasteEditRequest<'_>,
) -> Result<UnifiedEditOutcome> {
    if request.content.is_none() && request.title.is_none() {
        return Ok(UnifiedEditOutcome::InvalidContent {
            reason: "at least one of 'content' or 'title' must be provided.".to_owned(),
        });
    }
    let trimmed_title = match request.title {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: "paste title cannot be empty".to_owned(),
                });
            }
            Some(trimmed)
        }
        None => None,
    };
    if let Some(PasteContentPatch::Text(ref text)) = request.content
        && text.is_empty()
    {
        return Ok(UnifiedEditOutcome::InvalidContent {
            reason: "text content cannot be empty".to_owned(),
        });
    }

    let Some(snapshot) = paste_dao.get_no_delete_paste_snapshot(paste_id)? else {
        return Ok(UnifiedEditOutcome::NotFound);
    };
    if snapshot.paste.paste_state != paste_state::LOADED {
        return Ok(UnifiedEditOutcome::Loading(Box::new(snapshot.paste)));
    }
    if let EditPrecondition::Hash(expected_hash) = request.precondition
        && snapshot.paste.hash != expected_hash
    {
        return Ok(UnifiedEditOutcome::Conflict(
            EditConflictReason::PreconditionMismatch,
        ));
    }

    let type_name = snapshot.paste.paste_type().name;
    let Some(main_item) = snapshot.paste.paste_appear_item.as_ref() else {
        return Ok(UnifiedEditOutcome::NotEditable { type_name });
    };

    if let Some(content_patch) = request.content {
        edit_with_content(
            paste_dao,
            &snapshot,
            main_item,
            type_name,
            content_patch,
            trimmed_title,
            request.precondition,
        )
    } else if let Some(title) = trimmed_title {
        edit_title_only(
            paste_dao,
            &snapshot,
            main_item,
            type_name,
            title,
            request.precondition,
        )
    } else {
        unreachable!("validated at least one of content or title is Some")
    }
}

fn edit_with_content(
    paste_dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    type_name: &'static str,
    content_patch: PasteContentPatch<'_>,
    trimmed_title: Option<&str>,
    precondition: EditPrecondition<'_>,
) -> Result<UnifiedEditOutcome> {
    let old_url_item = match main_item {
        PasteItem::Url(u) => Some(u.clone()),
        _ => None,
    };

    let (mut new_main_item, derived_text_override, url_changed) = match (content_patch, main_item) {
        (PasteContentPatch::Text(new_text), PasteItem::Text(item)) => (
            PasteItem::Text(create::text(
                item.identifiers.clone(),
                new_text.into_owned(),
                strip_content_edit_extra_info(item.extra_info.as_ref()),
            )),
            None,
            false,
        ),
        (
            PasteContentPatch::Html {
                html,
                plain_text_companion,
            },
            PasteItem::Html(item),
        ) => {
            if plain_text_companion.is_none() && !has_extractable_html_text(&html) {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: "Invalid HTML content: cannot extract text from the provided HTML."
                        .to_owned(),
                });
            }
            (
                PasteItem::Html(create::html(
                    item.identifiers.clone(),
                    html.into_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                plain_text_companion.map(Cow::into_owned),
                false,
            )
        }
        (PasteContentPatch::ColorArgb(new_color_argb), PasteItem::Color(item)) => {
            if let EditPrecondition::ColorArgb(expected_argb) = precondition
                && item.color != expected_argb
            {
                return Ok(UnifiedEditOutcome::Conflict(
                    EditConflictReason::PreconditionMismatch,
                ));
            }
            (
                PasteItem::Color(create::color(
                    item.identifiers.clone(),
                    new_color_argb,
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                None,
                false,
            )
        }
        (PasteContentPatch::Auto(new_content), PasteItem::Text(item)) => {
            if new_content.is_empty() {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: "Content must not be empty.".to_owned(),
                });
            }
            (
                PasteItem::Text(create::text(
                    item.identifiers.clone(),
                    new_content.into_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                None,
                false,
            )
        }
        (PasteContentPatch::Auto(new_content), PasteItem::Html(item)) => {
            if !has_extractable_html_text(&new_content) {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: "Invalid HTML content: cannot extract text from the provided HTML."
                        .to_owned(),
                });
            }
            (
                PasteItem::Html(create::html(
                    item.identifiers.clone(),
                    new_content.into_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                None,
                false,
            )
        }
        (PasteContentPatch::Auto(new_content), PasteItem::Rtf(item)) => {
            if !new_content.trim_start().starts_with("{\\rtf") {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: "Invalid RTF content: must start with '{\\rtf'.".to_owned(),
                });
            }
            (
                PasteItem::Rtf(create::rtf(
                    item.identifiers.clone(),
                    new_content.into_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                None,
                false,
            )
        }
        (PasteContentPatch::Auto(new_content), PasteItem::Url(item)) => {
            if !is_valid_url(&new_content) {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: format!("'{new_content}' is not a valid URL."),
                });
            }
            let changed = item.url != new_content;
            (rebuild_url_item(item, &new_content), None, changed)
        }
        (PasteContentPatch::Auto(new_content), PasteItem::Color(item)) => {
            if let EditPrecondition::ColorArgb(expected_argb) = precondition
                && item.color != expected_argb
            {
                return Ok(UnifiedEditOutcome::Conflict(
                    EditConflictReason::PreconditionMismatch,
                ));
            }
            let trimmed = new_content.trim();
            let Some(argb) = to_color(trimmed) else {
                return Ok(UnifiedEditOutcome::InvalidContent {
                    reason: format!(
                        "Invalid color value: '{trimmed}'. Supported formats: #RGB, #RRGGBB, #RRGGBBAA, rgb(), rgba(), hsl(), hsla(), CSS color names."
                    ),
                });
            };
            (
                PasteItem::Color(create::color(
                    item.identifiers.clone(),
                    argb,
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                None,
                false,
            )
        }
        // Any mismatched typed patch or non-text-editable item (`Files` / `Images`).
        _ => return Ok(UnifiedEditOutcome::NotEditable { type_name }),
    };

    if matches!(precondition, EditPrecondition::ColorArgb(_))
        && !matches!(main_item, PasteItem::Color(_))
    {
        return Ok(UnifiedEditOutcome::Conflict(
            EditConflictReason::PreconditionMismatch,
        ));
    }

    if let Some(title) = trimmed_title {
        new_main_item.set_user_edit_name(title.to_owned());
    }
    if !new_main_item.is_valid() {
        return Ok(UnifiedEditOutcome::InvalidContent {
            reason: format!("Invalid {type_name} content: updated item cannot be stored."),
        });
    }

    let derived_text = derived_text_override.unwrap_or_else(|| reader::get_text(&new_main_item));
    let Some((new_collection_json, companions_size_delta)) =
        rebuild_raw_collection_for_edit(&snapshot.raw_collection, &derived_text)
    else {
        return Ok(UnifiedEditOutcome::Conflict(
            EditConflictReason::CorruptCollection,
        ));
    };

    let search_content =
        build_paste_search_content(snapshot.paste.source.as_deref(), &new_main_item);
    let added_size = (new_main_item.size() - main_item.size()) + companions_size_delta;
    let new_hash = new_main_item.hash().to_owned();
    let expected_hash = match precondition {
        EditPrecondition::Hash(h) => h,
        EditPrecondition::None | EditPrecondition::ColorArgb(_) => &snapshot.paste.hash,
    };

    let applied = paste_dao.update_paste_content_raw_json(
        snapshot,
        &new_main_item,
        &new_collection_json,
        &search_content,
        added_size,
        expected_hash,
    )?;
    if !applied {
        return Ok(UnifiedEditOutcome::Conflict(
            EditConflictReason::ConcurrentModification,
        ));
    }

    if url_changed && let Some(old_url) = old_url_item {
        let old_url_paste_item = PasteItem::Url(old_url);
        if old_url_paste_item.marketing_path().is_none() {
            clear_rendering_files(
                &old_url_paste_item,
                &snapshot.paste.paste_coordinate(),
                paste_dao.user_data_path_provider(),
            );
        }
    }

    Ok(UnifiedEditOutcome::Updated(PasteEditApplied {
        paste_id: snapshot.paste.id,
        type_name,
        new_item: Box::new(new_main_item),
        new_hash,
        url_changed,
    }))
}

fn edit_title_only(
    paste_dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    type_name: &'static str,
    trimmed_title: &str,
    precondition: EditPrecondition<'_>,
) -> Result<UnifiedEditOutcome> {
    if let EditPrecondition::ColorArgb(expected_argb) = precondition {
        let matches = matches!(main_item, PasteItem::Color(c) if c.color == expected_argb);
        if !matches {
            return Ok(UnifiedEditOutcome::Conflict(
                EditConflictReason::PreconditionMismatch,
            ));
        }
    }

    let mut updated_item = main_item.clone();
    updated_item.set_user_edit_name(trimmed_title.to_owned());
    strip_guide_index_from_item(&mut updated_item);

    let search_content =
        build_paste_search_content(snapshot.paste.source.as_deref(), &updated_item);
    let new_hash = updated_item.hash().to_owned();

    let applied = paste_dao.update_paste_appear_item_if_unchanged_raw(
        snapshot,
        &updated_item,
        &search_content,
        0,
    )?;
    if !applied {
        return Ok(UnifiedEditOutcome::Conflict(
            EditConflictReason::ConcurrentModification,
        ));
    }

    Ok(UnifiedEditOutcome::Updated(PasteEditApplied {
        paste_id: snapshot.paste.id,
        type_name,
        new_item: Box::new(updated_item),
        new_hash,
        url_changed: false,
    }))
}

fn has_extractable_html_text(html: &str) -> bool {
    get_html_text(html).is_some_and(|s| !s.trim().is_empty())
}

fn rebuild_url_item(url_item: &UrlPasteItem, new_url: &str) -> PasteItem {
    let base_extra = strip_content_edit_extra_info(url_item.extra_info.as_ref());
    let extra_info = base_extra.and_then(|info| {
        if new_url == url_item.url {
            Some(info)
        } else {
            let filtered: serde_json::Map<String, Value> = info
                .into_iter()
                .filter(|(k, _)| {
                    k.as_str() != properties::TITLE && k.as_str() != properties::MARKETING_PATH
                })
                .collect();
            (!filtered.is_empty()).then_some(filtered)
        }
    });
    PasteItem::Url(create::url(
        url_item.identifiers.clone(),
        new_url,
        extra_info,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteCollection, PasteType};
    use serde_json::json;

    use super::*;
    use crate::Database;
    use crate::paste::files::url_rendering_target_path;
    use crate::path::UserDataPathProvider;

    fn test_dao() -> (
        tempfile::TempDir,
        Arc<Database>,
        SqlPasteDao,
        Arc<UserDataPathProvider>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "unified-editor-test".into(),
            app_version: "3.0.1".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = SqlPasteDao::new(app_info, db.clone(), storage.clone());
        (dir, db, dao, storage)
    }

    fn insert_loaded(dao: &SqlPasteDao, item: PasteItem) -> (i64, String) {
        let hash = item.hash().to_owned();
        let paste = PasteData {
            id: 0,
            app_instance_id: "unified-editor-test".into(),
            paste_appear_item: Some(item.clone()),
            paste_collection: PasteCollection::default(),
            paste_type: item.paste_type().code,
            source: Some("Notes".into()),
            size: item.size(),
            hash: hash.clone(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        let id = dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        (id, hash)
    }

    #[test]
    fn strip_guide_index_removes_only_guide_key() {
        let mut map = ExtraInfo::new();
        map.insert(GUIDE_INDEX_KEY.to_owned(), json!(1));
        assert!(strip_guide_index(Some(&map)).is_none());

        map.insert("name".to_owned(), json!("Custom"));
        let stripped = strip_guide_index(Some(&map)).unwrap();
        assert_eq!(stripped.len(), 1);
        assert_eq!(stripped.get("name"), Some(&json!("Custom")));
    }

    #[test]
    fn rebuild_raw_collection_rebuilds_text_drops_stale_flavors_and_keeps_unknowns() {
        let text_companion =
            PasteItem::Text(create::text(vec!["text/plain".into()], "old".into(), None));
        let html_companion = PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>old</p>".into(),
            None,
        ));
        let unknown_companion = r#"{"type":999,"hash":"future","payload":"keep"}"#;
        let raw = Value::Array(vec![
            Value::String(text_companion.to_stored_json()),
            Value::String(html_companion.to_stored_json()),
            Value::String(unknown_companion.to_owned()),
        ])
        .to_string();

        let (rebuilt_json, delta) = rebuild_raw_collection_for_edit(&raw, "longer text").unwrap();
        let entries: Vec<Value> = serde_json::from_str(&rebuilt_json).unwrap();
        assert_eq!(entries.len(), 2);
        let first = PasteItem::from_stored_json(entries[0].as_str().unwrap()).unwrap();
        match first {
            PasteItem::Text(t) => assert_eq!(t.text, "longer text"),
            other => panic!("expected rebuilt text companion, got {other:?}"),
        }
        assert_eq!(entries[1].as_str().unwrap(), unknown_companion);
        let expected_delta =
            ("longer text".len() as i64 - text_companion.size()) - html_companion.size();
        assert_eq!(delta, expected_delta);

        assert!(rebuild_raw_collection_for_edit("not-json", "x").is_none());
    }

    #[test]
    fn apply_paste_edit_supports_all_css_colors_validates_html_rtf_and_cleans_url_cache() {
        let (_dir, db, dao, storage) = test_dao();

        // 1. Text edit preserves unknown companions and strips guideIndex.
        let mut extra = ExtraInfo::new();
        extra.insert(GUIDE_INDEX_KEY.to_owned(), json!(0));
        let (text_id, text_hash) = insert_loaded(
            &dao,
            PasteItem::Text(create::text(
                vec!["text/plain".into()],
                "Original guide".into(),
                Some(extra),
            )),
        );
        let unknown_companion = r#"{"type":999,"hash":"future","payload":"keep-me"}"#;
        let raw_collection =
            Value::Array(vec![Value::String(unknown_companion.into())]).to_string();
        db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteCollection = ?1 WHERE id = ?2",
                (&raw_collection, text_id),
            )
            .unwrap();
        let outcome = apply_paste_edit(
            &dao,
            text_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("Edited text".into())),
                title: None,
                precondition: EditPrecondition::Hash(&text_hash),
            },
        )
        .unwrap();
        assert!(matches!(outcome, UnifiedEditOutcome::Updated(_)));
        let updated = dao.get_no_delete_paste_snapshot(text_id).unwrap().unwrap();
        assert_eq!(updated.raw_collection, raw_collection);
        let extra = updated
            .paste
            .paste_appear_item
            .as_ref()
            .and_then(PasteItem::extra_info);
        assert!(
            extra.and_then(|e| e.get(GUIDE_INDEX_KEY)).is_none(),
            "guideIndex must be stripped after edit"
        );
        assert_eq!(updated.paste.content_revision(), 1);

        // 2. Color edit parses CSS hex (#RGB, #RRGGBB, #RRGGBBAA, whitespace) and rgb()/named colors.
        let (color_id, _) = insert_loaded(
            &dao,
            PasteItem::Color(create::color(Vec::new(), 0xFF00_0000_u32 as i32, None)),
        );
        for (input, expected_argb) in [
            ("#FF8000", 0xFFFF_8000_u32 as i32),
            ("#FF800080", 0x80FF_8000_u32 as i32),
            ("  00ffaa  ", 0xFF00_FFAA_u32 as i32),
            ("#FFF", 0xFFFF_FFFF_u32 as i32),
            ("rgb(0, 128, 255)", 0xFF00_80FF_u32 as i32),
            ("  transparent ", 0),
        ] {
            let outcome = apply_paste_edit(
                &dao,
                color_id,
                PasteEditRequest {
                    content: Some(PasteContentPatch::Auto(input.into())),
                    title: None,
                    precondition: EditPrecondition::None,
                },
            )
            .unwrap();
            match outcome {
                UnifiedEditOutcome::Updated(applied) => match *applied.new_item {
                    PasteItem::Color(c) => assert_eq!(c.color, expected_argb, "input={input}"),
                    other => panic!("expected color item, got {other:?}"),
                },
                other => panic!("expected Updated for '{input}', got {other:?}"),
            }
        }
        let bad_color = apply_paste_edit(
            &dao,
            color_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("#GGGGGG".into())),
                title: None,
                precondition: EditPrecondition::None,
            },
        )
        .unwrap();
        assert!(matches!(
            bad_color,
            UnifiedEditOutcome::InvalidContent { .. }
        ));

        // 3. Raw HTML & RTF edits enforce extractable text and `{\rtf` prefix.
        let (html_id, _) = insert_loaded(
            &dao,
            PasteItem::Html(create::html(
                vec!["text/html".into()],
                "<p>ok</p>".into(),
                None,
            )),
        );
        let bad_html = apply_paste_edit(
            &dao,
            html_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("<div><span>  </span></div>".into())),
                title: None,
                precondition: EditPrecondition::None,
            },
        )
        .unwrap();
        assert!(matches!(
            bad_html,
            UnifiedEditOutcome::InvalidContent { .. }
        ));

        let (rtf_id, _) = insert_loaded(
            &dao,
            PasteItem::Rtf(create::rtf(
                vec!["text/rtf".into()],
                r"{\rtf1 ok}".into(),
                None,
            )),
        );
        let bad_rtf = apply_paste_edit(
            &dao,
            rtf_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("not rtf".into())),
                title: None,
                precondition: EditPrecondition::None,
            },
        )
        .unwrap();
        assert!(matches!(bad_rtf, UnifiedEditOutcome::InvalidContent { .. }));

        // 4. URL edit clears stale title and removes cached rendering file only when URL changes.
        let mut url_extra = ExtraInfo::new();
        url_extra.insert(properties::TITLE.to_owned(), json!("Old Title"));
        let (url_id, url_hash) = insert_loaded(
            &dao,
            PasteItem::Url(create::url(
                vec!["application/x-java-url".into()],
                "https://old.example.com",
                Some(url_extra),
            )),
        );
        let stored_url = dao.get_loaded_paste_data(url_id).unwrap().unwrap();
        let render_path = url_rendering_target_path(
            stored_url.paste_appear_item.as_ref().unwrap(),
            &stored_url.paste_coordinate(),
            &storage,
        )
        .unwrap();
        std::fs::create_dir_all(render_path.parent().unwrap()).unwrap();
        std::fs::write(&render_path, b"preview").unwrap();

        let same_url = apply_paste_edit(
            &dao,
            url_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("https://old.example.com".into())),
                title: None,
                precondition: EditPrecondition::Hash(&url_hash),
            },
        )
        .unwrap();
        assert!(matches!(
            same_url,
            UnifiedEditOutcome::Updated(ref applied) if !applied.url_changed
        ));
        assert!(render_path.exists());

        let changed_url = apply_paste_edit(
            &dao,
            url_id,
            PasteEditRequest {
                content: Some(PasteContentPatch::Auto("https://new.example.com".into())),
                title: Some("Custom Link"),
                precondition: EditPrecondition::Hash(&url_hash),
            },
        )
        .unwrap();
        match changed_url {
            UnifiedEditOutcome::Updated(applied) => {
                assert!(applied.url_changed);
                assert_eq!(applied.type_name, PasteType::URL.name);
                assert_eq!(
                    applied.new_item.user_edit_name().as_deref(),
                    Some("Custom Link")
                );
            }
            other => panic!("expected Updated for URL change, got {other:?}"),
        }
        assert!(
            !render_path.exists(),
            "stale OpenGraph rendering cache must be deleted on URL change"
        );
    }
}
