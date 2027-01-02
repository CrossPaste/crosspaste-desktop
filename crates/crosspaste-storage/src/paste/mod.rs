//! Port of Kotlin `db/paste`: the paste rows (`SqlPasteDao`), the tags (`SqlPasteTagDao`), and
//! the FTS5 query a search runs (`pasteSearchFtsQuery`).

pub mod editor;
pub mod files;
mod icon;
mod paste_dao;
mod tag_dao;

pub use editor::{
    EditConflictReason, EditPrecondition, GUIDE_INDEX_KEY, PasteContentPatch, PasteEditApplied,
    PasteEditRequest, UnifiedEditOutcome, apply_paste_edit, build_paste_search_content,
    rebuild_raw_collection_for_edit, strip_content_edit_extra_info, strip_guide_index,
    strip_guide_index_from_item,
};
pub use icon::SourceIcon;
pub(crate) use paste_dao::mark_deleted_and_settle_paste_in_tx;
pub use paste_dao::{
    CloudFileReceivePrepare, CloudPasteReceipt, CompleteFileReceiveOutcome, DeleteReclaimCache,
    FileReceivePrepare, InTransactionGuardReject, LivePasteReceipt, PasteCursor, PastePage,
    PasteResourceInfo, PasteSearch, RawPasteSnapshot, SqlPasteDao, rewrite_managed_base_paths,
};
pub use tag_dao::{SqlPasteTagDao, SwitchPinOutcome, TagLinkOutcome};

/// Kotlin `pasteSearchFtsQuery`: the FTS5 MATCH expression for a paste search. Every term must
/// prefix-match the search content. Each term is quoted as an FTS5 string literal so
/// punctuation (".", "'", "@", "+", "-") is matched as text instead of being parsed as query
/// syntax.
pub fn paste_search_fts_query(search_terms: &[String]) -> String {
    let terms: Vec<String> = search_terms
        .iter()
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect();
    format!("pasteSearchContent:({})", terms.join(" AND "))
}

/// SQLDelight expands a collection parameter `IN ?` into one placeholder per element.
/// Placeholders are numbered from `first`, so they can follow numbered parameters.
pub(crate) fn in_list(first: usize, len: usize) -> String {
    // `IN ()` is a syntax error; callers return early on an empty list.
    debug_assert!(len > 0, "empty IN list");
    let placeholders: Vec<String> = (first..first + len).map(|i| format!("?{i}")).collect();
    format!("({})", placeholders.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_every_term_as_a_prefix() {
        assert_eq!(
            paste_search_fts_query(&["bar.com".into(), "say\"hi".into()]),
            "pasteSearchContent:(\"bar.com\"* AND \"say\"\"hi\"*)"
        );
    }

    #[test]
    fn in_list_numbers_placeholders() {
        assert_eq!(in_list(3, 2), "(?3, ?4)");
    }
}
