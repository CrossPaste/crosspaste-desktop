//! Guarded paste content editing, ported 1:1 from Kotlin `PasteContentEditor.kt`.
//!
//! Content edits keep every stored clipboard flavor consistent:
//! - The appear item is rebuilt with the new content while preserving `identifiers` and `extraInfo`
//!   (such as user-edited title and HTML background color).
//! - Plain-text companions in `paste_collection` are re-derived via [`reader::get_text`] (and
//!   dropped when the new content has no plain-text representation).
//! - Other text-like companions (`Html`, `Rtf`, `Url`, `Color`) are dropped rather than left stale.
//! - Non-text companions (`Files`, `Images`) are preserved.
//! - The write delegates to `PasteService`'s single old-value CAS statement
//!   keyed by `(paste_id, original_content_hash)` and the exact raw stored row snapshot, keeping
//!   CAS working on legacy Kotlin rows (e.g. string-encoded `extraInfo`) while still surfacing
//!   concurrent edits or deletions as [`PasteEditOutcome::Conflict`].

pub use crosspaste_app::paste::content_editor::PasteEditOutcome;
use crosspaste_app::paste::content_editor::PasteEditTarget;
use crosspaste_app::paste::paste_service::PasteService;

use crate::error::UiError;
use crate::layout_metrics::BUBBLE_MAX_EDIT_HISTORY_SIZE;
use crate::model::PasteKind;
use crate::rich_text::{
    RichTextDocument, parse_html_to_rich_text, rich_text_to_html, rich_text_to_plain_text,
};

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
    paste_service: &PasteService,
    paste_id: i64,
) -> Result<PasteEditSession, UiError> {
    match paste_service.load_paste_for_edit(paste_id)? {
        PasteEditTarget::Text {
            paste_id,
            original_content_hash,
            text,
        } => Ok(PasteEditSession {
            paste_id,
            kind: PasteKind::Text,
            original_content_hash,
            text: Some(text),
            rich_document: None,
            html_background_argb: None,
        }),
        PasteEditTarget::Html {
            paste_id,
            original_content_hash,
            html,
            background_argb,
        } => Ok(PasteEditSession {
            paste_id,
            kind: PasteKind::Html,
            original_content_hash,
            text: None,
            rich_document: Some(parse_html_to_rich_text(&html)),
            html_background_argb: background_argb,
        }),
    }
}

/// Saves edited plain-text content for a `Text` paste using optimistic concurrency.
pub fn update_paste_text_content(
    paste_service: &PasteService,
    paste_id: i64,
    new_text: String,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, UiError> {
    Ok(paste_service.update_paste_text_content(paste_id, new_text, original_content_hash)?)
}

/// Saves edited rich-text content for an `Html` paste by serializing `document` to clean HTML,
/// rebuilding derived plain-text companions + FTS search text, and committing with CAS.
pub fn update_paste_rich_text_content(
    paste_service: &PasteService,
    paste_id: i64,
    document: &RichTextDocument,
    original_content_hash: &str,
) -> Result<PasteEditOutcome, UiError> {
    let new_html = rich_text_to_html(document);
    let plain_text_companion = rich_text_to_plain_text(document);
    Ok(paste_service.update_paste_html_content(
        paste_id,
        new_html,
        plain_text_companion,
        original_content_hash,
    )?)
}

/// Recolors a `Color` paste using optimistic concurrency (matching Kotlin
/// `PasteContentEditor.updateColor`), rebuilding its derived plain-text companion (`#RRGGBBAA`)
/// and FTS search content while preserving `identifiers` and `extraInfo`.
pub fn update_paste_color(
    paste_service: &PasteService,
    paste_id: i64,
    new_color_argb: i32,
    original_color_argb: i32,
) -> Result<PasteEditOutcome, UiError> {
    Ok(paste_service.update_paste_color(paste_id, new_color_argb, original_color_argb)?)
}

// ---------------------------------------------------------------------------
// Bounded Undo/Redo Edit History (1:1 Kotlin `TextEditHistory.kt` + optional weight budget)
// ---------------------------------------------------------------------------

/// Default total snapshot byte budget (`32 MiB`) across retained undo entries when weighted
/// eviction is enabled.
pub const DEFAULT_EDIT_HISTORY_MAX_MEMORY_BYTES: i64 = 32 * 1024 * 1024;

/// Deterministic mutation plan produced by [`plan_edit_history_push`] so native shells (Swift,
/// C#, and Rust) execute identical redo-tail truncation, capacity eviction, and optional
/// memory-budget eviction without marshaling arbitrary generic values across FFI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditHistoryPushPlan {
    /// Truncate existing entries to this length (`<= weights.len()`) before appending `next`.
    pub truncate_from: u32,
    /// Number of oldest entries to evict from the front after appending `next`.
    pub drop_prefix: u32,
    /// Resulting `current_index` after truncation, append, and prefix eviction.
    pub new_index: u32,
    /// Resulting total weight across the surviving entries.
    pub new_total_weight: i64,
}

/// Computes the exact truncation and eviction plan for pushing a new entry of `next_weight` onto
/// an edit history whose current entries have weights `weights` and active cursor `current_index`.
pub fn plan_edit_history_push(
    weights: &[i64],
    current_index: u32,
    next_weight: i64,
    max_size: u32,
    max_total_weight: Option<i64>,
) -> EditHistoryPushPlan {
    let max_entries = (max_size as usize).max(1);
    let safe_next = next_weight.max(0);
    let truncate_from = (current_index as usize)
        .saturating_add(1)
        .min(weights.len());

    let new_len = truncate_from + 1;
    let mut drop_prefix = new_len.saturating_sub(max_entries);

    let mut total_weight: i64 = weights[drop_prefix..truncate_from]
        .iter()
        .map(|&w| w.max(0))
        .fold(0_i64, i64::saturating_add)
        .saturating_add(safe_next);

    if let Some(budget) = max_total_weight.filter(|&b| b > 0) {
        // Evict oldest entries until total retained weight fits within budget while always
        // keeping the newly pushed current entry so the stack is never empty.
        while new_len - drop_prefix > 1 && total_weight > budget {
            let evicted = weights[drop_prefix].max(0);
            total_weight = total_weight.saturating_sub(evicted);
            drop_prefix += 1;
        }
    }

    let surviving = new_len - drop_prefix;
    EditHistoryPushPlan {
        truncate_from: truncate_from as u32,
        drop_prefix: drop_prefix as u32,
        new_index: surviving.saturating_sub(1) as u32,
        new_total_weight: total_weight,
    }
}

/// Evaluates whether a plain-text edit has saveable changes, matching Kotlin
/// `PasteTextEditContentView.kt`: `current != original && !current.is_empty()`.
pub fn text_edit_has_changes(original: &str, current: &str) -> bool {
    current != original && !current.is_empty()
}

/// Bounded undo/redo history stack (`BUBBLE_MAX_EDIT_HISTORY_SIZE = 50`) with optional total
/// memory-weight budget, ported 1:1 from Kotlin `TextEditHistory.kt`.
#[derive(Debug, Clone)]
pub struct EditHistory<T> {
    entries: Vec<T>,
    weights: Vec<i64>,
    total_weight: i64,
    index: usize,
    max_size: usize,
    max_total_weight: Option<i64>,
}

impl<T: Clone + PartialEq> EditHistory<T> {
    pub fn new(initial: T) -> Self {
        Self::with_capacity(initial, BUBBLE_MAX_EDIT_HISTORY_SIZE)
    }

    pub fn with_capacity(initial: T, max_size: usize) -> Self {
        Self {
            entries: vec![initial],
            weights: vec![0],
            total_weight: 0,
            index: 0,
            max_size: max_size.max(1),
            max_total_weight: None,
        }
    }

    pub fn with_budget(
        initial: T,
        initial_weight: i64,
        max_size: usize,
        max_total_weight: i64,
    ) -> Self {
        let safe_initial = initial_weight.max(0);
        Self {
            entries: vec![initial],
            weights: vec![safe_initial],
            total_weight: safe_initial,
            index: 0,
            max_size: max_size.max(1),
            max_total_weight: (max_total_weight > 0).then_some(max_total_weight),
        }
    }

    pub fn current(&self) -> &T {
        &self.entries[self.index]
    }

    pub fn can_undo(&self) -> bool {
        self.index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn total_weight(&self) -> i64 {
        self.total_weight
    }

    /// Pushes a new unweighted snapshot if it differs from the current entry.
    pub fn push(&mut self, next: T) -> bool {
        self.push_weighted(next, 0)
    }

    /// Pushes a new weighted snapshot if it differs from the current entry, discarding any redo
    /// tail and enforcing both capacity and optional memory-weight budget.
    pub fn push_weighted(&mut self, next: T, weight: i64) -> bool {
        if self.entries[self.index] == next {
            return false;
        }
        let safe_weight = weight.max(0);
        let plan = plan_edit_history_push(
            &self.weights,
            self.index as u32,
            safe_weight,
            self.max_size as u32,
            self.max_total_weight,
        );
        self.entries.truncate(plan.truncate_from as usize);
        self.weights.truncate(plan.truncate_from as usize);
        self.entries.push(next);
        self.weights.push(safe_weight);
        if plan.drop_prefix > 0 {
            let drop = plan.drop_prefix as usize;
            self.entries.drain(0..drop);
            self.weights.drain(0..drop);
        }
        self.index = plan.new_index as usize;
        self.total_weight = plan.new_total_weight;
        true
    }

    /// Steps backward one entry, returning the restored snapshot if undo was possible.
    pub fn undo(&mut self) -> Option<&T> {
        if !self.can_undo() {
            return None;
        }
        self.index -= 1;
        Some(&self.entries[self.index])
    }

    /// Steps forward one entry, returning the restored snapshot if redo was possible.
    pub fn redo(&mut self) -> Option<&T> {
        if !self.can_redo() {
            return None;
        }
        self.index += 1;
        Some(&self.entries[self.index])
    }

    /// Discards any redo tail beyond the current index.
    pub fn clear_redo(&mut self) {
        if self.index + 1 < self.entries.len() {
            let removed_weight: i64 = self.weights[self.index + 1..].iter().sum();
            self.entries.truncate(self.index + 1);
            self.weights.truncate(self.index + 1);
            self.total_weight = self.total_weight.saturating_sub(removed_weight);
        }
    }

    /// Resets the history to a single clean baseline entry (e.g. after a successful save).
    pub fn reset(&mut self, baseline: T) {
        self.reset_weighted(baseline, 0);
    }

    pub fn reset_weighted(&mut self, baseline: T, weight: i64) {
        let safe_weight = weight.max(0);
        self.entries.clear();
        self.weights.clear();
        self.entries.push(baseline);
        self.weights.push(safe_weight);
        self.total_weight = safe_weight;
        self.index = 0;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{
        PasteCollection, PasteData, PasteItem, PasteType, create, paste_state, properties, reader,
    };
    use crosspaste_storage::database::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;
    use crate::rich_text::{RichTextParagraph, RichTextRun, RichTextStyle};

    struct TestDb {
        _dir: tempfile::TempDir,
        db: Arc<Database>,
        dao: Arc<SqlPasteDao>,
        service: Arc<PasteService>,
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
        let dao = Arc::new(SqlPasteDao::new(
            app_info,
            Arc::clone(&db),
            Arc::clone(&paths),
        ));
        let service = crate::build_test_paste_service(
            "test-instance",
            Arc::clone(&db),
            Arc::clone(&dao),
            paths,
        );
        TestDb {
            _dir: dir,
            db,
            dao,
            service,
        }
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
                    paste_uuid: PasteData::generate_paste_uuid(),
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

        let session = load_paste_for_edit(&f.service, paste.id).unwrap();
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
            &f.service,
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
            update_paste_text_content(&f.service, paste.id, "second".into(), &paste.hash).unwrap();
        assert_eq!(first_edit, PasteEditOutcome::Updated);

        let stale_edit =
            update_paste_text_content(&f.service, paste.id, "third".into(), &paste.hash).unwrap();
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

        let _session = load_paste_for_edit(&f.service, paste.id).unwrap();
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
            update_paste_rich_text_content(&f.service, paste.id, &edited, &paste.hash).unwrap();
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
            update_paste_text_content(&f.service, paste.id, String::new(), &paste.hash).unwrap();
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
            &f.service,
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
        let html_outcome = update_paste_rich_text_content(
            &f.service,
            html_paste.id,
            &edited_doc,
            &html_paste.hash,
        )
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
        let outcome = update_paste_rich_text_content(
            &f.service,
            html_paste.id,
            &edited_doc,
            &html_paste.hash,
        )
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
            &f.service,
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

        let outcome = update_paste_color(&f.service, paste.id, new_argb, old_argb).unwrap();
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
            update_paste_color(&f.service, paste.id, 0xFF00_0000_u32 as i32, old_argb).unwrap();
        assert_eq!(conflict, PasteEditOutcome::Conflict);

        // Non-color paste returns NotEditable.
        let text_paste = insert_paste(
            &f.dao,
            PasteItem::Text(create::text(vec![], "plain".into(), None)),
            vec![],
            PasteType::TEXT,
        );
        let not_editable =
            update_paste_color(&f.service, text_paste.id, new_argb, old_argb).unwrap();
        assert_eq!(not_editable, PasteEditOutcome::NotEditable);
    }

    #[test]
    fn edit_history_enforces_capacity_redo_truncation_and_weight_budget() {
        let mut h = EditHistory::with_capacity("v0".to_owned(), 3);
        assert!(!h.can_undo());
        assert!(!h.can_redo());
        assert!(!h.push("v0".to_owned()));
        assert!(h.push("v1".to_owned()));
        assert!(h.push("v2".to_owned()));
        assert!(h.push("v3".to_owned()));
        assert_eq!(h.len(), 3);
        assert_eq!(h.current(), "v3");
        assert_eq!(h.undo().map(String::as_str), Some("v2"));
        assert_eq!(h.undo().map(String::as_str), Some("v1"));
        assert_eq!(h.undo(), None);
        assert_eq!(h.redo().map(String::as_str), Some("v2"));
        assert!(h.push("v2b".to_owned()));
        assert!(!h.can_redo());
        assert_eq!(h.current(), "v2b");

        let mut budgeted = EditHistory::with_budget("seed".to_owned(), 72, 50, 200);
        assert!(budgeted.push_weighted("0123456789".to_owned(), 84));
        assert_eq!(budgeted.total_weight(), 156);
        assert!(budgeted.push_weighted("abcdefghij".to_owned(), 84));
        assert_eq!(budgeted.len(), 2);
        assert_eq!(budgeted.total_weight(), 168);
        assert!(budgeted.push_weighted("huge".to_owned(), 500));
        assert_eq!(budgeted.len(), 1);
        assert_eq!(budgeted.total_weight(), 500);
        assert_eq!(budgeted.current(), "huge");

        assert!(!text_edit_has_changes("same", "same"));
        assert!(!text_edit_has_changes("same", ""));
        assert!(text_edit_has_changes("old", "new"));
    }
}
