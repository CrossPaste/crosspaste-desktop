//! Paste items and their wire (network) JSON format.
//!
//! Wire format = kotlinx.serialization polymorphic `PasteItem` with discriminator `type`
//! (`"text"`, `"url"`, ...). Field order and explicit `null`s are part of the contract.
//! The legacy database/import format lives in [`super::stored`].

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{FileInfoTree, PasteType, properties};

pub type ExtraInfo = serde_json::Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PasteItem {
    #[serde(rename = "color")]
    Color(ColorPasteItem),
    #[serde(rename = "files")]
    Files(FilesPasteItem),
    #[serde(rename = "html")]
    Html(HtmlPasteItem),
    #[serde(rename = "images")]
    Images(ImagesPasteItem),
    #[serde(rename = "rtf")]
    Rtf(RtfPasteItem),
    #[serde(rename = "text")]
    Text(TextPasteItem),
    #[serde(rename = "url")]
    Url(UrlPasteItem),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPasteItem {
    pub identifiers: Vec<String>,
    pub hash: String,
    pub size: i64,
    pub text: String,
    #[serde(default)]
    pub extra_info: Option<ExtraInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UrlPasteItem {
    pub identifiers: Vec<String>,
    pub hash: String,
    pub size: i64,
    pub url: String,
    #[serde(default)]
    pub extra_info: Option<ExtraInfo>,
}

/// HTML item. Its hand-written Kotlin serializer puts `html` before `size` and sends
/// `extraInfo` as a JSON *string*; decoding also accepts an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlPasteItem {
    #[serde(default)]
    pub identifiers: Vec<String>,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub html: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default, with = "extra_info_as_string")]
    pub extra_info: Option<ExtraInfo>,
}

/// RTF item; same wire quirks as [`HtmlPasteItem`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RtfPasteItem {
    #[serde(default)]
    pub identifiers: Vec<String>,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub rtf: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default, with = "extra_info_as_string")]
    pub extra_info: Option<ExtraInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorPasteItem {
    pub identifiers: Vec<String>,
    pub hash: String,
    pub size: i64,
    /// ARGB packed into a signed 32-bit int.
    pub color: i32,
    #[serde(default)]
    pub extra_info: Option<ExtraInfo>,
}

/// Shared shape of file-bearing items (files and images).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesPasteItem {
    pub identifiers: Vec<String>,
    pub count: i64,
    pub hash: String,
    pub size: i64,
    /// Local-only: directory the files live in, or `None` for managed storage. Never on the wire.
    #[serde(skip)]
    pub base_path: Option<String>,
    /// One entry per direct child of the paste root, keyed by the child's file name.
    pub file_info_tree_map: IndexMap<String, FileInfoTree>,
    pub relative_path_list: Vec<String>,
    #[serde(default)]
    pub extra_info: Option<ExtraInfo>,
}

pub type ImagesPasteItem = FilesPasteItem;

impl PasteItem {
    pub fn paste_type(&self) -> PasteType {
        match self {
            PasteItem::Color(_) => PasteType::COLOR,
            PasteItem::Files(_) => PasteType::FILE,
            PasteItem::Html(_) => PasteType::HTML,
            PasteItem::Images(_) => PasteType::IMAGE,
            PasteItem::Rtf(_) => PasteType::RTF,
            PasteItem::Text(_) => PasteType::TEXT,
            PasteItem::Url(_) => PasteType::URL,
        }
    }

    pub fn identifiers(&self) -> &[String] {
        match self {
            PasteItem::Color(i) => &i.identifiers,
            PasteItem::Files(i) | PasteItem::Images(i) => &i.identifiers,
            PasteItem::Html(i) => &i.identifiers,
            PasteItem::Rtf(i) => &i.identifiers,
            PasteItem::Text(i) => &i.identifiers,
            PasteItem::Url(i) => &i.identifiers,
        }
    }

    pub fn hash(&self) -> &str {
        match self {
            PasteItem::Color(i) => &i.hash,
            PasteItem::Files(i) | PasteItem::Images(i) => &i.hash,
            PasteItem::Html(i) => &i.hash,
            PasteItem::Rtf(i) => &i.hash,
            PasteItem::Text(i) => &i.hash,
            PasteItem::Url(i) => &i.hash,
        }
    }

    pub fn size(&self) -> i64 {
        match self {
            PasteItem::Color(i) => i.size,
            PasteItem::Files(i) | PasteItem::Images(i) => i.size,
            PasteItem::Html(i) => i.size,
            PasteItem::Rtf(i) => i.size,
            PasteItem::Text(i) => i.size,
            PasteItem::Url(i) => i.size,
        }
    }

    pub fn extra_info(&self) -> Option<&ExtraInfo> {
        match self {
            PasteItem::Color(i) => i.extra_info.as_ref(),
            PasteItem::Files(i) | PasteItem::Images(i) => i.extra_info.as_ref(),
            PasteItem::Html(i) => i.extra_info.as_ref(),
            PasteItem::Rtf(i) => i.extra_info.as_ref(),
            PasteItem::Text(i) => i.extra_info.as_ref(),
            PasteItem::Url(i) => i.extra_info.as_ref(),
        }
    }

    pub fn extra_info_mut(&mut self) -> Option<&mut ExtraInfo> {
        match self {
            PasteItem::Color(i) => i.extra_info.as_mut(),
            PasteItem::Files(i) | PasteItem::Images(i) => i.extra_info.as_mut(),
            PasteItem::Html(i) => i.extra_info.as_mut(),
            PasteItem::Rtf(i) => i.extra_info.as_mut(),
            PasteItem::Text(i) => i.extra_info.as_mut(),
            PasteItem::Url(i) => i.extra_info.as_mut(),
        }
    }

    pub fn clear_empty_extra_info(&mut self) {
        let slot = match self {
            PasteItem::Color(i) => &mut i.extra_info,
            PasteItem::Files(i) | PasteItem::Images(i) => &mut i.extra_info,
            PasteItem::Html(i) => &mut i.extra_info,
            PasteItem::Rtf(i) => &mut i.extra_info,
            PasteItem::Text(i) => &mut i.extra_info,
            PasteItem::Url(i) => &mut i.extra_info,
        };
        if slot.as_ref().is_some_and(ExtraInfo::is_empty) {
            *slot = None;
        }
    }

    /// Attaches encoded native clipboard formats (`extraInfo.nativeFormats`).
    pub fn set_native_formats(&mut self, value: Value) {
        let extra = match self {
            PasteItem::Color(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Files(i) | PasteItem::Images(i) => {
                i.extra_info.get_or_insert_with(ExtraInfo::new)
            }
            PasteItem::Html(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Rtf(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Text(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Url(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
        };
        extra.insert(properties::NATIVE_FORMATS.to_owned(), value);
    }

    /// Whether the item carries usable content (`PasteItem.isValid()`).
    pub fn is_valid(&self) -> bool {
        match self {
            PasteItem::Color(i) => {
                i.size == 8 && !i.hash.is_empty() && i.hash == i.color.to_string()
            }
            PasteItem::Files(i) | PasteItem::Images(i) => {
                i.count > 0
                    && !i.hash.is_empty()
                    && i.size > 0
                    && !i.file_info_tree_map.is_empty()
                    && !i.relative_path_list.is_empty()
                    && i.relative_path_list.len() == i.file_info_tree_map.len()
            }
            PasteItem::Html(i) => !i.hash.is_empty() && i.size > 0 && !i.html.is_empty(),
            PasteItem::Rtf(i) => !i.hash.is_empty() && i.size > 0 && !i.rtf.is_empty(),
            PasteItem::Text(i) => !i.hash.is_empty() && i.size > 0 && !i.text.is_empty(),
            PasteItem::Url(i) => !i.hash.is_empty() && i.size > 0 && !i.url.is_empty(),
        }
    }

    /// User-edited display name (`extraInfo.name`).
    pub fn user_edit_name(&self) -> Option<String> {
        self.extra_info()?
            .get(properties::NAME)
            .and_then(primitive_content)
    }

    /// Sets the user-edited display name (`extraInfo.name`).
    pub fn set_user_edit_name(&mut self, name: String) {
        let extra = match self {
            PasteItem::Color(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Files(i) | PasteItem::Images(i) => {
                i.extra_info.get_or_insert_with(ExtraInfo::new)
            }
            PasteItem::Html(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Rtf(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Text(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Url(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
        };
        extra.insert(properties::NAME.to_owned(), Value::String(name));
    }

    pub fn marketing_path(&self) -> Option<String> {
        self.extra_info()?
            .get(properties::MARKETING_PATH)
            .and_then(primitive_content)
    }

    /// Monotonic in-place edit revision (`extraInfo.contentRevision`), `0` when never edited.
    pub fn content_revision(&self) -> u64 {
        self.extra_info()
            .and_then(|extra| extra.get(properties::CONTENT_REVISION))
            .and_then(primitive_content)
            .and_then(|raw| raw.parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Stamps `extraInfo.contentRevision` when `revision > 0`.
    pub fn set_content_revision(&mut self, revision: u64) {
        if revision == 0 {
            return;
        }
        let extra = match self {
            PasteItem::Color(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Files(i) | PasteItem::Images(i) => {
                i.extra_info.get_or_insert_with(ExtraInfo::new)
            }
            PasteItem::Html(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Rtf(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Text(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Url(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
        };
        extra.insert(
            properties::CONTENT_REVISION.to_owned(),
            Value::Number(revision.into()),
        );
    }

    /// Removes `extraInfo.contentRevision` (used when locally editing a remote paste forks it
    /// away from the sender's sync lineage).
    pub fn clear_content_revision(&mut self) {
        if let Some(extra) = self.extra_info_mut() {
            extra.remove(properties::CONTENT_REVISION);
        }
        self.clear_empty_extra_info();
    }

    /// Returns `true` when this image item is currently displaying an inline cloud thumbnail
    /// preview while full-resolution originals remain in R2 (`extraInfo.cloudOriginalPending`).
    pub fn is_cloud_original_pending(&self) -> bool {
        self.extra_info()
            .and_then(|extra| extra.get(properties::CLOUD_ORIGINAL_PENDING))
            .is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("true"))
    }

    /// Total original image count recorded alongside a cloud thumbnail preview
    /// (`extraInfo.cloudOriginalCount`).
    pub fn cloud_original_count(&self) -> Option<usize> {
        self.extra_info()
            .and_then(|extra| extra.get(properties::CLOUD_ORIGINAL_COUNT))
            .and_then(primitive_content)
            .and_then(|raw| raw.parse::<usize>().ok())
            .filter(|&n| n > 0)
    }

    /// Marks this item as a cloud thumbnail preview waiting for `original_count` full-res originals.
    pub fn set_cloud_original_pending(&mut self, original_count: usize) {
        let extra = match self {
            PasteItem::Color(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Files(i) | PasteItem::Images(i) => {
                i.extra_info.get_or_insert_with(ExtraInfo::new)
            }
            PasteItem::Html(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Rtf(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Text(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
            PasteItem::Url(i) => i.extra_info.get_or_insert_with(ExtraInfo::new),
        };
        extra.insert(
            properties::CLOUD_ORIGINAL_PENDING.to_owned(),
            Value::Bool(true),
        );
        extra.insert(
            properties::CLOUD_ORIGINAL_COUNT.to_owned(),
            Value::Number((original_count.max(1) as u64).into()),
        );
    }

    /// Clears `cloudOriginalPending` and `cloudOriginalCount` once full-resolution originals land.
    pub fn clear_cloud_original_pending(&mut self) {
        if let Some(extra) = self.extra_info_mut() {
            extra.shift_remove(properties::CLOUD_ORIGINAL_PENDING);
            extra.shift_remove(properties::CLOUD_ORIGINAL_COUNT);
        }
        self.clear_empty_extra_info();
    }
}

impl UrlPasteItem {
    pub fn title(&self) -> Option<String> {
        self.extra_info
            .as_ref()?
            .get(properties::TITLE)
            .and_then(primitive_content)
    }
}

impl HtmlPasteItem {
    /// Background color (`extraInfo.background`), 0 when absent or not an int.
    pub fn background_color(&self) -> i32 {
        background_color(self.extra_info.as_ref())
    }
}

impl RtfPasteItem {
    pub fn background_color(&self) -> i32 {
        background_color(self.extra_info.as_ref())
    }
}

fn background_color(extra_info: Option<&ExtraInfo>) -> i32 {
    extra_info
        .and_then(|e| e.get(properties::BACKGROUND))
        .and_then(primitive_content)
        .and_then(|c| c.parse::<i32>().ok())
        .unwrap_or(0)
}

/// Text content of a non-null JSON primitive (matching kotlinx `JsonPrimitive.contentOrNull`):
/// strings unquoted, numbers and booleans stringified; `None` for `null`, arrays, and objects.
pub(crate) fn primitive_content(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// `extraInfo` of HTML/RTF items: encoded as a JSON string; decoded from an object or a
/// string holding an object; anything else decodes to `None`.
mod extra_info_as_string {
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    use super::ExtraInfo;

    pub fn serialize<S: Serializer>(
        extra_info: &Option<ExtraInfo>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match extra_info {
            Some(map) => serializer.serialize_str(&Value::Object(map.clone()).to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ExtraInfo>, D::Error> {
        Ok(match Value::deserialize(deserializer)? {
            Value::Object(map) => Some(map),
            Value::String(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(map)) => Some(map),
                _ => None,
            },
            _ => None,
        })
    }
}
