//! Legacy database/import JSON format (`toStoredJson` / `fromStoredJson`).
//!
//! Differs from the wire format: `type` is the numeric type code, `identifiers` is one
//! comma-joined string, `extraInfo` is an object omitted when absent, file items carry
//! `basePath`, and a stored `PasteData` nests its items as JSON *strings*.

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::item::primitive_content;
use super::{
    ColorPasteItem, ExtraInfo, FileInfoTree, FilesPasteItem, HtmlPasteItem, PasteCollection,
    PasteData, PasteItem, PasteType, RtfPasteItem, TextPasteItem, UrlPasteItem,
};

impl PasteItem {
    pub fn to_stored_json(&self) -> String {
        let mut obj = Map::new();
        obj.insert("type".into(), json!(self.paste_type().code));
        obj.insert("identifiers".into(), json!(self.identifiers().join(",")));
        match self {
            PasteItem::Files(i) | PasteItem::Images(i) => {
                obj.insert("count".into(), json!(i.count));
                obj.insert("hash".into(), json!(i.hash));
                obj.insert("size".into(), json!(i.size));
                if let Some(base_path) = &i.base_path {
                    obj.insert("basePath".into(), json!(base_path));
                }
                obj.insert("relativePathList".into(), json!(i.relative_path_list));
                obj.insert(
                    "fileInfoTreeMap".into(),
                    serde_json::to_value(&i.file_info_tree_map).expect("file tree serializes"),
                );
            }
            _ => {
                obj.insert("hash".into(), json!(self.hash()));
                obj.insert("size".into(), json!(self.size()));
                let (key, value) = match self {
                    PasteItem::Color(i) => ("color", json!(i.color)),
                    PasteItem::Html(i) => ("html", json!(i.html)),
                    PasteItem::Rtf(i) => ("rtf", json!(i.rtf)),
                    PasteItem::Text(i) => ("text", json!(i.text)),
                    PasteItem::Url(i) => ("url", json!(i.url)),
                    PasteItem::Files(_) | PasteItem::Images(_) => unreachable!(),
                };
                obj.insert(key.into(), value);
            }
        }
        if let Some(extra_info) = self.extra_info() {
            obj.insert("extraInfo".into(), Value::Object(extra_info.clone()));
        }
        Value::Object(obj).to_string()
    }

    /// `None` for malformed JSON, a missing required field, or an unsupported type code.
    pub fn from_stored_json(text: &str) -> Option<PasteItem> {
        let obj = parse_object(text)?;
        let code: i32 = content(&obj, "type")?.parse().ok()?;
        let identifiers = parse_identifiers(&content(&obj, "identifiers")?);
        let hash = content(&obj, "hash")?;
        let size: i64 = content(&obj, "size")?.parse().ok()?;
        let extra_info = extra_info_from(&obj);
        let item = match PasteType::from_code(code) {
            PasteType::TEXT => PasteItem::Text(TextPasteItem {
                identifiers,
                hash,
                size,
                text: content(&obj, "text")?,
                extra_info,
            }),
            PasteType::URL => PasteItem::Url(UrlPasteItem {
                identifiers,
                hash,
                size,
                url: content(&obj, "url")?,
                extra_info,
            }),
            PasteType::HTML => PasteItem::Html(HtmlPasteItem {
                identifiers,
                hash,
                html: content(&obj, "html")?,
                size,
                extra_info,
            }),
            PasteType::RTF => PasteItem::Rtf(RtfPasteItem {
                identifiers,
                hash,
                rtf: content(&obj, "rtf")?,
                size,
                extra_info,
            }),
            PasteType::COLOR => PasteItem::Color(ColorPasteItem {
                identifiers,
                hash,
                size,
                color: content(&obj, "color")?.parse().ok()?,
                extra_info,
            }),
            file_type @ (PasteType::FILE | PasteType::IMAGE) => {
                let tree_value = obj.get("fileInfoTreeMap").filter(|v| v.is_object())?;
                let file_info_tree_map: IndexMap<String, FileInfoTree> =
                    serde_json::from_value(tree_value.clone()).ok()?;
                let relative_path_list = obj
                    .get("relativePathList")?
                    .as_array()?
                    .iter()
                    .map(primitive_content)
                    .collect::<Option<Vec<_>>>()?;
                let files = FilesPasteItem {
                    identifiers,
                    // Recomputed from the tree; the stored count is not trusted.
                    count: file_info_tree_map.values().map(FileInfoTree::count).sum(),
                    hash,
                    size,
                    base_path: obj.get("basePath").and_then(primitive_content),
                    file_info_tree_map,
                    relative_path_list,
                    extra_info,
                };
                if file_type == PasteType::FILE {
                    PasteItem::Files(files)
                } else {
                    PasteItem::Images(files)
                }
            }
            _ => return None,
        };
        Some(item)
    }
}

impl PasteCollection {
    /// A JSON array of stored item JSON strings.
    pub fn to_stored_json(&self) -> String {
        let items: Vec<Value> = self
            .paste_items
            .iter()
            .map(|i| Value::String(i.to_stored_json()))
            .collect();
        Value::Array(items).to_string()
    }

    /// Strict: any undecodable item fails the whole collection.
    pub fn from_stored_json(text: &str) -> Option<PasteCollection> {
        let array: Vec<Value> = serde_json::from_str(text).ok()?;
        let paste_items = array
            .iter()
            .map(|v| primitive_content(v).and_then(|s| PasteItem::from_stored_json(&s)))
            .collect::<Option<Vec<_>>>()?;
        Some(PasteCollection { paste_items })
    }

    /// Database read path: skips undecodable items, empty collection on malformed JSON.
    pub fn from_stored_json_tolerant(text: &str) -> PasteCollection {
        let Ok(array) = serde_json::from_str::<Vec<Value>>(text) else {
            return PasteCollection::default();
        };
        let paste_items = array
            .iter()
            .filter_map(|v| primitive_content(v).and_then(|s| PasteItem::from_stored_json(&s)))
            .collect();
        PasteCollection { paste_items }
    }
}

impl PasteData {
    pub fn to_stored_json(&self) -> String {
        let mut obj = Map::new();
        obj.insert("appInstanceId".into(), json!(self.app_instance_id));
        obj.insert("favorite".into(), json!(self.favorite));
        if let Some(item) = &self.paste_appear_item {
            obj.insert("pasteAppearItem".into(), json!(item.to_stored_json()));
        }
        obj.insert(
            "pasteCollection".into(),
            json!(self.paste_collection.to_stored_json()),
        );
        obj.insert("pasteType".into(), json!(self.paste_type));
        if let Some(source) = &self.source {
            obj.insert("source".into(), json!(source));
        }
        obj.insert("size".into(), json!(self.size));
        obj.insert("hash".into(), json!(self.hash));
        Value::Object(obj).to_string()
    }

    /// Import/legacy path. `id` is not stored and stays -1.
    pub fn from_stored_json(text: &str) -> Option<PasteData> {
        let obj = parse_object(text)?;
        let paste_appear_item = match obj.get("pasteAppearItem") {
            Some(v) => Some(PasteItem::from_stored_json(&primitive_content(v)?)?),
            None => None,
        };
        let paste_type: i64 = content(&obj, "pasteType")?.parse().ok()?;
        Some(PasteData {
            app_instance_id: content(&obj, "appInstanceId")?,
            favorite: match content(&obj, "favorite")?.as_str() {
                "true" => true,
                "false" => false,
                _ => return None,
            },
            paste_appear_item,
            paste_collection: PasteCollection::from_stored_json(&content(
                &obj,
                "pasteCollection",
            )?)?,
            paste_type: paste_type as i32,
            source: obj.get("source").and_then(primitive_content),
            size: content(&obj, "size")?.parse().ok()?,
            hash: content(&obj, "hash")?,
            ..PasteData::default()
        })
    }
}

fn parse_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(text).ok()? {
        Value::Object(obj) => Some(obj),
        _ => None,
    }
}

fn content(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(primitive_content)
}

fn parse_identifiers(value: &str) -> Vec<String> {
    if value.is_empty() {
        Vec::new()
    } else {
        value.split(',').map(str::to_owned).collect()
    }
}

/// `extraInfo` stored as an object, or (older rows) as a string holding an object.
fn extra_info_from(obj: &Map<String, Value>) -> Option<ExtraInfo> {
    match obj.get("extraInfo")? {
        Value::Object(map) => Some(map.clone()),
        Value::String(text) => match serde_json::from_str(text).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

/// Ported from Kotlin `PasteStoredCodecTest`.
#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::paste::create;

    const UNKNOWN_ITEM: &str = r#"{"type":999,"hash":"future"}"#;

    fn text_item(text: &str) -> PasteItem {
        PasteItem::Text(create::text(vec![], text.into(), None))
    }

    #[test]
    fn collection_roundtrip_keeps_every_item() {
        let original = PasteCollection {
            paste_items: vec![text_item("first"), text_item("second")],
        };
        let restored = PasteCollection::from_stored_json(&original.to_stored_json()).unwrap();
        assert_eq!(restored, original);
        assert!(restored.paste_items[0].identifiers().is_empty());
    }

    #[test]
    fn collection_rejects_unknown_item_type_atomically() {
        let stored = json!([text_item("known").to_stored_json(), UNKNOWN_ITEM]).to_string();
        assert_eq!(PasteCollection::from_stored_json(&stored), None);
    }

    #[test]
    fn paste_data_rejects_unknown_appear_item() {
        let stored = json!({
            "appInstanceId": "compatibility-test",
            "favorite": false,
            "pasteAppearItem": UNKNOWN_ITEM,
            "pasteCollection": "[]",
            "pasteType": 999,
            "size": 0,
            "hash": "future",
        })
        .to_string();
        assert_eq!(PasteData::from_stored_json(&stored), None);
    }

    #[test]
    fn tolerant_collection_skips_bad_items() {
        let known = text_item("known");
        let stored = json!([known.to_stored_json(), UNKNOWN_ITEM, "not-json"]).to_string();
        let collection = PasteCollection::from_stored_json_tolerant(&stored);
        assert_eq!(collection.paste_items, vec![known]);
    }

    #[test]
    fn tolerant_collection_is_empty_on_corrupt_json() {
        let collection = PasteCollection::from_stored_json_tolerant("not-json");
        assert!(collection.paste_items.is_empty());
    }
}
