//! Shared raw-JSON collection rebuild and guide-index helpers used by in-place paste editors
//! across `crosspaste-app` (UI bubble editor, CLI editor) and `crosspaste-mcp`.

use crosspaste_core::paste::{ExtraInfo, PasteItem, create, properties};
use serde_json::Value;

/// `extraInfo` key tagging built-in onboarding guide cards so locale switches can refresh
/// unmodified cards without overwriting user edits.
pub const GUIDE_INDEX_KEY: &str = "guideIndex";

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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
}
