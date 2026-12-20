use serde::{Deserialize, Serialize};

use super::{PasteItem, PasteType, paste_state};
use crate::time::now_epoch_millis;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteCollection {
    pub paste_items: Vec<PasteItem>,
}

/// One clipboard capture (`PasteData`).
///
/// Wire format follows the hand-written `PasteDataSerializer`: every field is optional on
/// decode, `pasteAppearItem` is omitted (not `null`) when absent, and the local-only
/// fields after `hash` never travel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PasteData {
    pub id: i64,
    pub app_instance_id: String,
    pub favorite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste_appear_item: Option<PasteItem>,
    pub paste_collection: PasteCollection,
    pub paste_type: i32,
    pub source: Option<String>,
    pub size: i64,
    pub hash: String,
    /// Local-only. Decoding stamps "now", as the Kotlin serializer does.
    #[serde(skip)]
    pub create_time: i64,
    #[serde(skip)]
    pub paste_search_content: Option<String>,
    /// Local-only. Decoded pastes start as [`paste_state::LOADING`].
    #[serde(skip)]
    pub paste_state: i32,
    #[serde(skip)]
    pub remote: bool,
}

impl Default for PasteData {
    fn default() -> Self {
        PasteData {
            id: -1,
            app_instance_id: String::new(),
            favorite: false,
            paste_appear_item: None,
            paste_collection: PasteCollection::default(),
            paste_type: 0,
            source: None,
            size: 0,
            hash: String::new(),
            create_time: now_epoch_millis(),
            paste_search_content: None,
            paste_state: paste_state::LOADING,
            remote: false,
        }
    }
}

/// Kotlin `PasteCoordinate`: what names a paste's directories in managed storage
/// (`<appInstanceId>/<yyyy-MM-dd>/<id>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteCoordinate {
    pub id: i64,
    pub app_instance_id: String,
    pub create_time: i64,
}

impl PasteData {
    /// Kotlin `getPasteCoordinate()`.
    pub fn paste_coordinate(&self) -> PasteCoordinate {
        PasteCoordinate {
            id: self.id,
            app_instance_id: self.app_instance_id.clone(),
            create_time: self.create_time,
        }
    }

    pub fn paste_type(&self) -> PasteType {
        PasteType::from_code(self.paste_type)
    }

    /// The appear item followed by the collection items.
    pub fn appear_items(&self) -> impl Iterator<Item = &PasteItem> {
        self.paste_appear_item
            .iter()
            .chain(self.paste_collection.paste_items.iter())
    }

    /// LOADED pastes need valid content; LOADING ones are still being captured.
    pub fn is_valid(&self) -> bool {
        match self.paste_state {
            paste_state::LOADED => self.has_valid_content(),
            paste_state::LOADING => true,
            _ => false,
        }
    }

    /// Whether the appear item matches the declared type and carries usable content.
    pub fn has_valid_content(&self) -> bool {
        let Some(item) = &self.paste_appear_item else {
            return false;
        };
        // Kotlin matches by interface: an images item also satisfies FILE (PasteImages : PasteFiles).
        let matches_type = match self.paste_type() {
            PasteType::FILE => matches!(item, PasteItem::Files(_) | PasteItem::Images(_)),
            expected => !expected.is_invalid() && item.paste_type() == expected,
        };
        matches_type && item.is_valid()
    }

    pub fn is_file_type(&self) -> bool {
        matches!(self.paste_type(), PasteType::FILE | PasteType::IMAGE)
    }
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use super::*;
    use crate::paste::{FileInfoTree, create, paste_state};

    fn loaded(paste_type: PasteType, item: PasteItem) -> PasteData {
        PasteData {
            paste_type: paste_type.code,
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    #[test]
    fn images_item_satisfies_file_type() {
        let tree = IndexMap::from([(
            "a.png".to_owned(),
            FileInfoTree::File {
                size: 3,
                hash: "h".into(),
            },
        )]);
        let images = create::files(vec![], None, vec!["a.png".into()], tree, None);
        assert!(loaded(PasteType::FILE, PasteItem::Images(images.clone())).is_valid());
        assert!(!loaded(PasteType::TEXT, PasteItem::Images(images)).is_valid());
    }

    #[test]
    fn validity_follows_state() {
        let text = PasteItem::Text(create::text(vec![], String::new(), None));
        let mut data = loaded(PasteType::TEXT, text);
        assert!(!data.is_valid(), "empty text is not valid content");
        data.paste_state = paste_state::LOADING;
        assert!(data.is_valid(), "capture still in progress");
        data.paste_state = paste_state::DELETED;
        assert!(!data.is_valid());
    }
}
