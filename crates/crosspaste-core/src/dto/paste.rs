use serde::{Deserialize, Serialize};

use crate::paste::PasteItem;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPasteCollection {
    pub paste_items: Vec<PasteItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPasteLabel {
    pub id: String,
    pub color: i32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPasteData {
    pub id: String,
    pub app_instance_id: String,
    pub paste_id: i64,
    pub paste_type: i32,
    pub source: Option<String>,
    pub size: i64,
    pub hash: String,
    pub favorite: bool,
    pub paste_appear_item: Option<PasteItem>,
    pub paste_collection: Option<SyncPasteCollection>,
    /// A set on the Kotlin side; order is preserved on the wire.
    pub labels: Vec<SyncPasteLabel>,
}
