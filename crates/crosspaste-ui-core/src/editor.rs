//! Guarded paste content editing, ported 1:1 from Kotlin `PasteContentEditor.kt`.
//!
//! Content edits keep every stored clipboard flavor consistent:
//! - The appear item is rebuilt with the new content while preserving `identifiers` and `extraInfo`
//!   (such as user-edited title and HTML background color).
//! - Plain-text companions in `paste_collection` are re-derived via [`reader::get_text`] (and
//!   dropped when the new content has no plain-text representation).
//! - Other text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped rather than left stale.
//! - Non-text companions (`Files`, `Images`) are preserved.
//! - The write uses a single old-value CAS statement (`SqlPasteDao::update_paste_content_raw`)
//!   keyed by `(paste_id, original_content_hash)` and the exact raw stored row snapshot, keeping
//!   CAS working on legacy Kotlin rows (e.g. string-encoded `extraInfo`) while still surfacing
//!   concurrent edits or deletions as [`PasteEditOutcome::Conflict`].

use crosspaste_core::paste::{
    PasteItem, create, paste_state, reader, search_content::create_search_content,
};
use crosspaste_storage::paste::{RawPasteSnapshot, SqlPasteDao};
use serde_json::Value;

use crate::error::UiError;
use crate::model::PasteKind;
use crate::rich_text::{
    RichTextDocument, parse_html_to_rich_text, rich_text_to_html, rich_text_to_plain_text,
};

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

/// Snapshot loaded when opening the Bubble Editor for a `Text` or `Html` paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteEditSession {
    pub paste_id: i64,
    pub kind: PasteKind,
    /// Original row content hash passed back to the save command for optimistic concurrency.
    pub original_content_hash: String,
    /// Populated when `kind == PasteKind::Text`.
    pub text: Option<String>,
    /// Populated when `kind == PasteKind::Html`.
    pub rich_document: Option<RichTextDocument>,
    /// Stored HTML background color ARGB (`0xAARRGGBB`), or `None` when transparent/unset.
    pub html_background_argb: Option<i32>,
}

/// Loads a `LOADED` text or HTML paste into a [`PasteEditSession`] for the Bubble Editor.
pub fn load_paste_for_edit(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
) -> Result<PasteEditSession, UiError> {
    let paste = paste_dao
        .get_loaded_paste_data(paste_id)?
        .ok_or(UiError::PasteNotFound { paste_id })?;
    let Some(appear) = paste.paste_appear_item.as_ref() else {
        return Err(UiError::InvalidInput(format!(
            "paste {paste_id} has no editable content"
        )));
    };

    match appear {
        PasteItem::Text(text_item) => Ok(PasteEditSession {
            paste_id: paste.id,
            kind: PasteKind::Text,
            original_content_hash: paste.hash,
            text: Some(text_item.text.clone()),
            rich_document: None,
            html_background_argb: None,
        }),
        PasteItem::Html(html_item) => {
            let bg = html_item.background_color();
            Ok(PasteEditSession {
                paste_id: paste.id,
                kind: PasteKind::Html,
                original_content_hash: paste.hash,
                text: None,
                rich_document: Some(parse_html_to_rich_text(&html_item.html)),
                html_background_argb: (bg != 0).then_some(bg),
            })
        }
        _ => Err(UiError::InvalidInput(format!(
            "paste {paste_id} is not editable in the bubble editor"
        ))),
    }
}

/// Saves edited plain-text content for a `Text` paste using optimistic concurrency.
pub fn update_paste_text_content(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_text: String,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, UiError> {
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
        crate::guide::strip_guide_index(text_item.extra_info.as_ref()),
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

/// Saves edited rich-text content for an `Html` paste by serializing `document` to clean HTML,
/// rebuilding derived plain-text companions + FTS search text, and committing with CAS.
pub fn update_paste_rich_text_content(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    document: &RichTextDocument,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, UiError> {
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

    let new_html = rich_text_to_html(document);
    let plain_text_companion = rich_text_to_plain_text(document);
    let new_main = PasteItem::Html(create::html(
        html_item.identifiers.clone(),
        new_html,
        crate::guide::strip_guide_index(html_item.extra_info.as_ref()),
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
pub fn update_paste_color(
    paste_dao: &SqlPasteDao,
    paste_id: i64,
    new_color_argb: i32,
    original_color_argb: i32,
) -> Result<PasteEditOutcome, UiError> {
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
        crate::guide::strip_guide_index(color_item.extra_info.as_ref()),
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

fn apply_edit(
    paste_dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    new_main: PasteItem,
    derived_text_override: Option<String>,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, UiError> {
    let paste = &snapshot.paste;
    let derived_text = derived_text_override.unwrap_or_else(|| reader::get_text(&new_main));

    // Rebuild the raw `pasteCollection` JSON array element by element so any unknown/future
    // companion flavor that this build cannot decode is preserved verbatim instead of being
    // silently dropped by `PasteCollection::from_stored_json_tolerant`. Refuse to overwrite
    // if the stored collection is not a valid JSON array.
    let Ok(raw_entries) = serde_json::from_str::<Vec<Value>>(&snapshot.raw_collection) else {
        return Ok(PasteEditOutcome::Conflict);
    };

    let mut new_raw_entries: Vec<Value> = Vec::with_capacity(raw_entries.len());
    let mut companions_size_delta: i64 = 0;

    for entry in raw_entries {
        match entry.as_str().and_then(PasteItem::from_stored_json) {
            Some(PasteItem::Text(text_item)) => {
                if !derived_text.is_empty() {
                    let rebuilt = PasteItem::Text(create::text(
                        text_item.identifiers.clone(),
                        derived_text.clone(),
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

    let added_size = (new_main.size() - main_item.size()) + companions_size_delta;
    let new_collection_json = Value::Array(new_raw_entries).to_string();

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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteCollection, PasteData, PasteType, paste_state, properties};
    use crosspaste_storage::database::Database;
    use crosspaste_storage::path::UserDataPathProvider;
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;
    use crate::rich_text::{RichTextParagraph, RichTextRun, RichTextStyle};

    struct TestDb {
        _dir: tempfile::TempDir,
        db: Arc<Database>,
        dao: SqlPasteDao,
    }

    fn fixture() -> TestDb {
        let dir = tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("crosspaste.db")).unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "3.0.0".into(),
            app_revision: "dev".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = SqlPasteDao::new(app_info, Arc::clone(&db), paths);
        TestDb { _dir: dir, db, dao }
    }

    fn insert_paste(
        dao: &SqlPasteDao,
        appear: PasteItem,
        companions: Vec<PasteItem>,
        paste_type: PasteType,
    ) -> PasteData {
        let size = appear.size() + companions.iter().map(PasteItem::size).sum::<i64>();
        let hash = appear.hash().to_owned();
        let id = dao
            .create_paste_data(
                &PasteData {
                    id: 0,
                    app_instance_id: "test-instance".into(),
                    paste_appear_item: Some(appear),
                    paste_collection: PasteCollection {
                        paste_items: companions,
                    },
                    paste_search_content: None,
                    paste_type: paste_type.code,
                    size,
                    hash,
                    source: Some("Notes".into()),
                    create_time: 1_700_000_000_000,
                    remote: false,
                    favorite: false,
                    paste_state: paste_state::LOADED,
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        dao.get_no_delete_paste_data(id).unwrap().unwrap()
    }

    #[test]
    fn html_edit_rederives_plain_text_companion_drops_stale_flavors_and_keeps_metadata() {
        let f = fixture();
        let extra = json!({
            properties::BACKGROUND: 0xFF11_2233_u32 as i32,
            properties::NAME: "My Snippet",
        })
        .as_object()
        .cloned();
        let html = PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>old words</p>".into(),
            extra,
        ));
        let paste = insert_paste(
            &f.dao,
            html,
            vec![
                PasteItem::Text(create::text(
                    vec!["Unicode String".into()],
                    "old words".into(),
                    None,
                )),
                PasteItem::Url(create::url(
                    vec!["application/x-java-url".into()],
                    "https://old.example.com",
                    None,
                )),
                PasteItem::Rtf(create::rtf(
                    vec!["text/rtf".into()],
                    r"{\rtf1 old}".into(),
                    None,
                )),
            ],
            PasteType::HTML,
        );

        let session = load_paste_for_edit(&f.dao, paste.id).unwrap();
        assert_eq!(session.kind, PasteKind::Html);
        assert_eq!(session.original_content_hash, paste.hash);
        assert_eq!(session.html_background_argb, Some(0xFF11_2233_u32 as i32));

        let edited = RichTextDocument {
            paragraphs: vec![RichTextParagraph::new(vec![RichTextRun::new(
                "new words",
                RichTextStyle {
                    bold: true,
                    ..Default::default()
                },
            )])],
        };
        let outcome = update_paste_rich_text_content(
            &f.dao,
            paste.id,
            &edited,
            &session.original_content_hash,
        )
        .unwrap();
        assert_eq!(outcome, PasteEditOutcome::Updated);

        let stored = f.dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let Some(PasteItem::Html(stored_html)) = stored.paste_appear_item.as_ref() else {
            panic!("expected HtmlPasteItem");
        };
        assert_eq!(stored_html.html, "<p><b>new words</b></p>");
        assert_eq!(stored_html.background_color(), 0xFF11_2233_u32 as i32);
        assert_eq!(
            stored
                .paste_appear_item
                .as_ref()
                .and_then(PasteItem::user_edit_name),
            Some("My Snippet".to_owned())
        );

        let companions = &stored.paste_collection.paste_items;
        assert_eq!(companions.len(), 1);
        match &companions[0] {
            PasteItem::Text(t) => assert_eq!(t.text, "new words"),
            other => panic!("expected re-derived TextPasteItem, got {other:?}"),
        }

        // Verify FTS search index updated to match the edited words and kept custom title.
        let found = f
            .dao
            .search_paste_data_page(
                &crosspaste_storage::paste::PasteSearch {
                    search_terms: vec!["new".into()],
                    local: None,
                    paste_type_list: vec![],
                    include_unknown_paste_type: false,
                    sort: true,
                    tag: None,
                    limit: 50,
                },
                None,
            )
            .unwrap();
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].id, paste.id);
    }

    #[test]
    fn text_edit_rejects_stale_hash_and_preserves_row() {
        let f = fixture();
        let paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                "first".into(),
                None,
            )),
            vec![],
            PasteType::TEXT,
        );

        let first_edit =
            update_paste_text_content(&f.dao, paste.id, "second".into(), &paste.hash).unwrap();
        assert_eq!(first_edit, PasteEditOutcome::Updated);

        let stale_edit =
            update_paste_text_content(&f.dao, paste.id, "third".into(), &paste.hash).unwrap();
        assert_eq!(stale_edit, PasteEditOutcome::Conflict);

        let stored = f.dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let Some(PasteItem::Text(t)) = stored.paste_appear_item.as_ref() else {
            panic!("expected TextPasteItem");
        };
        assert_eq!(t.text, "second");
    }

    #[test]
    fn closing_without_saving_leaves_row_untouched() {
        let f = fixture();
        let original_html = "<p style=\"text-indent: 2em;\">untouched</p>";
        let paste = insert_paste(
            &f.dao,
            PasteItem::Html(create::html(
                vec!["text/html".into()],
                original_html.into(),
                None,
            )),
            vec![],
            PasteType::HTML,
        );

        let _session = load_paste_for_edit(&f.dao, paste.id).unwrap();
        let stored = f.dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        assert_eq!(stored.hash, paste.hash);
        let Some(PasteItem::Html(h)) = stored.paste_appear_item.as_ref() else {
            panic!("expected HtmlPasteItem");
        };
        assert_eq!(h.html, original_html);
    }

    #[test]
    fn html_edit_preserves_blank_lines_and_literal_backslash_n_in_plain_text_companion() {
        let f = fixture();
        let paste = insert_paste(
            &f.dao,
            PasteItem::Html(create::html(
                vec!["text/html".into()],
                "<p>old</p>".into(),
                None,
            )),
            vec![PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                "old".into(),
                None,
            ))],
            PasteType::HTML,
        );

        let edited = RichTextDocument {
            paragraphs: vec![
                RichTextParagraph::new(vec![RichTextRun::plain(r#"First printf("hi\n")"#)]),
                RichTextParagraph::default(),
                RichTextParagraph::new(vec![RichTextRun::plain("Second")]),
            ],
        };
        let outcome =
            update_paste_rich_text_content(&f.dao, paste.id, &edited, &paste.hash).unwrap();
        assert_eq!(outcome, PasteEditOutcome::Updated);

        let stored = f.dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let companions = &stored.paste_collection.paste_items;
        assert_eq!(companions.len(), 1);
        match &companions[0] {
            PasteItem::Text(t) => assert_eq!(t.text, "First printf(\"hi\\n\")\n\nSecond"),
            other => panic!("expected TextPasteItem companion, got {other:?}"),
        }
    }

    #[test]
    fn text_edit_rejects_empty_text() {
        let f = fixture();
        let paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(vec![], "hello".into(), None)),
            vec![],
            PasteType::TEXT,
        );

        let outcome =
            update_paste_text_content(&f.dao, paste.id, String::new(), &paste.hash).unwrap();
        assert!(matches!(outcome, PasteEditOutcome::InvalidContent { .. }));
    }

    #[test]
    fn text_and_html_edits_succeed_on_legacy_kotlin_rows_with_string_encoded_extra_info() {
        let f = fixture();
        let text_paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                "legacy text".into(),
                json!({ "userEditName": "Legacy Note" })
                    .as_object()
                    .cloned(),
            )),
            vec![],
            PasteType::TEXT,
        );
        let html_paste = insert_paste(
            &f.dao,
            PasteItem::Html(create::html(
                vec!["text/html".into()],
                "<p>legacy html</p>".into(),
                json!({ "backgroundColor": -1 }).as_object().cloned(),
            )),
            vec![PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                "legacy html".into(),
                json!({ "userEditName": "Legacy Companion" })
                    .as_object()
                    .cloned(),
            ))],
            PasteType::HTML,
        );

        // Rewrite stored JSON into Kotlin's legacy string-encoded `extraInfo` format so
        // re-serialization differs from the stored raw column text.
        let legacy_text_appear = text_paste
            .paste_appear_item
            .as_ref()
            .unwrap()
            .to_stored_json()
            .replace(
                r#""extraInfo":{"userEditName":"Legacy Note"}"#,
                r#""extraInfo":"{\"userEditName\":\"Legacy Note\"}""#,
            );
        assert_ne!(
            legacy_text_appear,
            text_paste
                .paste_appear_item
                .as_ref()
                .unwrap()
                .to_stored_json()
        );
        let legacy_html_appear = html_paste
            .paste_appear_item
            .as_ref()
            .unwrap()
            .to_stored_json()
            .replace(
                r#""extraInfo":{"backgroundColor":-1}"#,
                r#""extraInfo":"{\"backgroundColor\":-1}""#,
            );
        assert_ne!(
            legacy_html_appear,
            html_paste
                .paste_appear_item
                .as_ref()
                .unwrap()
                .to_stored_json()
        );
        let mut collection_entries: Vec<String> =
            serde_json::from_str(&html_paste.paste_collection.to_stored_json()).unwrap();
        collection_entries[0] = collection_entries[0].replace(
            r#""extraInfo":{"userEditName":"Legacy Companion"}"#,
            r#""extraInfo":"{\"userEditName\":\"Legacy Companion\"}""#,
        );
        let legacy_html_collection = serde_json::to_string(&collection_entries).unwrap();
        assert_ne!(
            legacy_html_collection,
            html_paste.paste_collection.to_stored_json()
        );
        f.db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = ?1 WHERE id = ?2",
                (legacy_text_appear, text_paste.id),
            )
            .unwrap();
        f.db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = ?1, pasteCollection = ?2 WHERE id = ?3",
                (legacy_html_appear, legacy_html_collection, html_paste.id),
            )
            .unwrap();

        let text_outcome = update_paste_text_content(
            &f.dao,
            text_paste.id,
            "updated legacy text".into(),
            &text_paste.hash,
        )
        .unwrap();
        assert_eq!(text_outcome, PasteEditOutcome::Updated);

        let updated_text = f.dao.get_loaded_paste_data(text_paste.id).unwrap().unwrap();
        assert_eq!(
            updated_text
                .paste_appear_item
                .as_ref()
                .map(reader::get_text),
            Some("updated legacy text".to_owned())
        );

        let edited_doc = RichTextDocument {
            paragraphs: vec![RichTextParagraph::new(vec![RichTextRun::plain(
                "updated legacy html",
            )])],
        };
        let html_outcome =
            update_paste_rich_text_content(&f.dao, html_paste.id, &edited_doc, &html_paste.hash)
                .unwrap();
        assert_eq!(html_outcome, PasteEditOutcome::Updated);

        let updated_html = f.dao.get_loaded_paste_data(html_paste.id).unwrap().unwrap();
        assert_eq!(
            updated_html
                .paste_appear_item
                .as_ref()
                .map(reader::get_text),
            Some("updated legacy html".to_owned())
        );
    }

    #[test]
    fn edit_preserves_unknown_companion_entries_verbatim_and_refuses_corrupt_collection() {
        let f = fixture();
        let html_paste = insert_paste(
            &f.dao,
            PasteItem::Html(create::html(
                vec!["text/html".into()],
                "<p>original</p>".into(),
                None,
            )),
            vec![PasteItem::Text(create::text(
                vec!["Unicode String".into()],
                "original".into(),
                None,
            ))],
            PasteType::HTML,
        );

        let unknown_companion =
            r#"{"type":999,"identifiers":"application/x-future","hash":"future-hash","size":42}"#;
        let mut entries: Vec<String> =
            serde_json::from_str(&html_paste.paste_collection.to_stored_json()).unwrap();
        entries.push(unknown_companion.to_owned());
        let mixed_collection = serde_json::to_string(&entries).unwrap();
        f.db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteCollection = ?1 WHERE id = ?2",
                (&mixed_collection, html_paste.id),
            )
            .unwrap();

        let edited_doc = RichTextDocument {
            paragraphs: vec![RichTextParagraph::new(vec![RichTextRun::plain("revised")])],
        };
        let outcome =
            update_paste_rich_text_content(&f.dao, html_paste.id, &edited_doc, &html_paste.hash)
                .unwrap();
        assert_eq!(outcome, PasteEditOutcome::Updated);

        let updated_snapshot = f
            .dao
            .get_no_delete_paste_snapshot(html_paste.id)
            .unwrap()
            .unwrap();
        let saved_entries: Vec<String> =
            serde_json::from_str(&updated_snapshot.raw_collection).unwrap();
        assert_eq!(saved_entries.len(), 2);
        assert!(saved_entries.iter().any(|entry| entry == unknown_companion));
        assert_eq!(updated_snapshot.paste.paste_collection.paste_items.len(), 1);
        match &updated_snapshot.paste.paste_collection.paste_items[0] {
            PasteItem::Text(t) => assert_eq!(t.text, "revised"),
            other => panic!("expected updated Text companion, got {other:?}"),
        }

        // Corrupt non-array pasteCollection must be refused rather than overwritten.
        let corrupt_paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(vec![], "before".into(), None)),
            vec![],
            PasteType::TEXT,
        );
        f.db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteCollection = 'not-a-json-array' WHERE id = ?1",
                (corrupt_paste.id,),
            )
            .unwrap();
        let corrupt_outcome = update_paste_text_content(
            &f.dao,
            corrupt_paste.id,
            "after".into(),
            &corrupt_paste.hash,
        )
        .unwrap();
        assert_eq!(corrupt_outcome, PasteEditOutcome::Conflict);
        let unchanged = f
            .dao
            .get_no_delete_paste_snapshot(corrupt_paste.id)
            .unwrap()
            .unwrap();
        assert_eq!(unchanged.raw_collection, "not-a-json-array");
    }

    #[test]
    fn color_edit_rebuilds_text_companion_search_index_and_enforces_cas() {
        let f = fixture();
        let old_argb = 0xFF11_2233_u32 as i32;
        let new_argb = 0x80AA_BBCC_u32 as i32;
        let extra = json!({ properties::NAME: "Brand Accent" })
            .as_object()
            .cloned();
        let paste = insert_paste(
            &f.dao,
            PasteItem::Color(create::color(
                vec!["Unicode String".into()],
                old_argb,
                extra,
            )),
            vec![
                PasteItem::Text(create::text(
                    vec!["Unicode String".into()],
                    "#112233FF".into(),
                    None,
                )),
                PasteItem::Html(create::html(
                    vec!["text/html".into()],
                    "<span>#112233</span>".into(),
                    None,
                )),
            ],
            PasteType::COLOR,
        );

        let outcome = update_paste_color(&f.dao, paste.id, new_argb, old_argb).unwrap();
        assert_eq!(outcome, PasteEditOutcome::Updated);

        let stored = f.dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let Some(PasteItem::Color(stored_color)) = stored.paste_appear_item.as_ref() else {
            panic!("expected ColorPasteItem");
        };
        assert_eq!(stored_color.color, new_argb);
        assert_eq!(stored_color.hash, new_argb.to_string());
        assert_eq!(
            stored
                .paste_appear_item
                .as_ref()
                .and_then(PasteItem::user_edit_name),
            Some("Brand Accent".to_owned())
        );

        // Plain-text companion re-derived to new hex; stale HTML companion dropped.
        assert_eq!(stored.paste_collection.paste_items.len(), 1);
        match &stored.paste_collection.paste_items[0] {
            PasteItem::Text(t) => assert_eq!(t.text, "#AABBCC80"),
            other => panic!("expected updated TextPasteItem companion, got {other:?}"),
        }

        // Stale original color rejected with Conflict.
        let conflict =
            update_paste_color(&f.dao, paste.id, 0xFF00_0000_u32 as i32, old_argb).unwrap();
        assert_eq!(conflict, PasteEditOutcome::Conflict);

        // Non-color paste returns NotEditable.
        let text_paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(vec![], "plain".into(), None)),
            vec![],
            PasteType::TEXT,
        );
        let not_editable = update_paste_color(&f.dao, text_paste.id, new_argb, old_argb).unwrap();
        assert_eq!(not_editable, PasteEditOutcome::NotEditable);
    }
}
