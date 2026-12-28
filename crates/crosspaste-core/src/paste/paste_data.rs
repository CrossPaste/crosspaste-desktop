use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::{Uuid, Version};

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
    /// Stable cross-channel item identity (UUID v7). Appended as the 10th optional wire field
    /// after `hash` so legacy 2.x peers safely ignore it. Missing or invalid wire values are
    /// assigned a `legacy:<uuidv7>` placeholder by the receiver (for L3 deduplication backfill)
    /// and omitted when re-serialized on the wire.
    #[serde(
        default = "PasteData::generate_legacy_lan_paste_uuid",
        skip_serializing_if = "PasteData::should_omit_paste_uuid_on_wire",
        serialize_with = "serialize_paste_uuid",
        deserialize_with = "deserialize_paste_uuid"
    )]
    pub paste_uuid: String,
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
            paste_uuid: Self::generate_paste_uuid(),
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
    /// Maximum allowed length of a cloud/wire `pasteUuid` (`openapi.yaml` `itemId <= 64 chars`).
    pub const MAX_PASTE_UUID_LENGTH: usize = 64;

    /// Prefix tagging locally synthesized `pasteUuid` values assigned when a legacy LAN peer omits
    /// `pasteUuid` on the wire. Only rows with this prefix are eligible for L3 cloud UUID backfill
    /// (`origin + hash + pasteType`), preventing repeated copies of identical content (`X -> Y -> X`)
    /// from overwriting canonical UUIDs.
    pub const LEGACY_LAN_UUID_PREFIX: &'static str = "legacy:";

    /// Generates a fresh canonical UUID v7 string (lowercase RFC 9562).
    pub fn generate_paste_uuid() -> String {
        Uuid::now_v7().to_string()
    }

    /// Generates a locally synthesized placeholder UUID for pastes received from legacy LAN peers
    /// that did not send `pasteUuid`.
    pub fn generate_legacy_lan_paste_uuid() -> String {
        format!(
            "{}{}",
            Self::LEGACY_LAN_UUID_PREFIX,
            Self::generate_paste_uuid()
        )
    }

    pub fn is_legacy_synthesized_paste_uuid(paste_uuid: &str) -> bool {
        paste_uuid.starts_with(Self::LEGACY_LAN_UUID_PREFIX)
    }

    /// Returns `true` when `paste_uuid` is valid to transmit on the wire as a canonical identity.
    pub fn is_valid_wire_paste_uuid(paste_uuid: &str) -> bool {
        let trimmed = paste_uuid.trim();
        !trimmed.is_empty()
            && trimmed.len() <= Self::MAX_PASTE_UUID_LENGTH
            && !Self::is_legacy_synthesized_paste_uuid(trimmed)
    }

    /// Returns `true` when `raw` is a syntactically valid RFC 9562 UUID v7 string.
    pub fn is_valid_uuid_v7(raw: &str) -> bool {
        Uuid::parse_str(raw).is_ok_and(|uuid| uuid.get_version() == Some(Version::SortRand))
    }

    fn should_omit_paste_uuid_on_wire(paste_uuid: &str) -> bool {
        !Self::is_valid_wire_paste_uuid(paste_uuid)
    }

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

    /// Returns `true` when this paste currently shows a cloud inline thumbnail preview while
    /// full-resolution originals remain in R2 (`extraInfo.cloudOriginalPending == true`).
    pub fn is_cloud_original_pending(&self) -> bool {
        self.paste_appear_item
            .as_ref()
            .is_some_and(PasteItem::is_cloud_original_pending)
    }

    /// Monotonic in-place edit revision carried on `pasteAppearItem.extraInfo.contentRevision`.
    pub fn content_revision(&self) -> u64 {
        self.paste_appear_item
            .as_ref()
            .map_or(0, PasteItem::content_revision)
    }

    /// Returns `true` when `self` and `other` carry the same synced content body (immune to
    /// receiver-side OpenGraph title enrichment and local card renames).
    ///
    /// File-type pastes are never edited in place (and local paths are rewritten on receive), so
    /// two file-type items sharing a canonical `pasteUuid` always represent the same content.
    pub fn has_same_sync_content(&self, other: &PasteData) -> bool {
        if self.is_file_type() || other.is_file_type() {
            return self.is_file_type() && other.is_file_type();
        }
        if self.paste_type != other.paste_type {
            return false;
        }
        if self.hash.is_empty() && other.hash.is_empty() {
            return self.paste_appear_item == other.paste_appear_item
                && self.paste_collection == other.paste_collection;
        }
        if self.hash != other.hash {
            return false;
        }
        match (&self.paste_appear_item, &other.paste_appear_item) {
            (Some(PasteItem::Html(a)), Some(PasteItem::Html(b))) => {
                a.background_color() == b.background_color()
            }
            _ => true,
        }
    }

    /// Classifies how an incoming remote delivery (`self`) should be reconciled against an
    /// existing active `LOADED` row (`existing`) sharing the same canonical `pasteUuid`.
    pub fn classify_same_uuid_loaded(&self, existing: &PasteData) -> SameUuidConflictAction {
        if self.is_file_type() || existing.is_file_type() {
            return SameUuidConflictAction::Suppress;
        }
        if !existing.remote || existing.app_instance_id != self.app_instance_id {
            return SameUuidConflictAction::Suppress;
        }
        if self.content_revision() <= existing.content_revision() {
            return SameUuidConflictAction::Suppress;
        }
        if self.has_same_sync_content(existing) {
            SameUuidConflictAction::AdvanceRevisionOnly
        } else {
            SameUuidConflictAction::UpdateContentInPlace
        }
    }

    /// Returns `true` when `self` (an incoming remote delivery sharing `pasteUuid` with an
    /// already-`LOADED` row `existing`) is a strictly newer in-place edited content change from
    /// the same origin device rather than a duplicate or stale out-of-order retry.
    pub fn is_valid_content_update_for(&self, existing: &PasteData) -> bool {
        self.classify_same_uuid_loaded(existing) == SameUuidConflictAction::UpdateContentInPlace
    }
}

/// Reconciliation decision when an incoming remote paste matches an active `LOADED` local row
/// by canonical `pasteUuid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameUuidConflictAction {
    /// Duplicate delivery or stale lower/equal revision: ignore without DB or clipboard writes.
    Suppress,
    /// Same origin and identical synced content, but strictly higher `contentRevision` (e.g.,
    /// `X0 -> Y1 -> X2` where `X2` arrives ahead of delayed `Y1`): advance the stored row's
    /// `contentRevision` in place so delayed `Y1` cannot roll back `X`, without writing the OS
    /// clipboard or relaying.
    AdvanceRevisionOnly,
    /// Same origin, changed content, and strictly higher `contentRevision`: update the existing
    /// row in place (preserving its `id`, `favorite`, and `PasteTagEntity` tags), write the OS
    /// clipboard, and allow relay.
    UpdateContentInPlace,
}

fn serialize_paste_uuid<S: Serializer>(paste_uuid: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(paste_uuid.trim())
}

fn deserialize_paste_uuid<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw
        .as_deref()
        .map(str::trim)
        .filter(|value| PasteData::is_valid_wire_paste_uuid(value))
        .map(str::to_owned)
        .unwrap_or_else(PasteData::generate_legacy_lan_paste_uuid))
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

    #[test]
    fn wire_round_trip_appends_optional_paste_uuid_and_preserves_legacy_compat() {
        let uuid = PasteData::generate_paste_uuid();
        assert!(PasteData::is_valid_uuid_v7(&uuid));

        let text = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "hello".into(),
            None,
        ));
        let paste = PasteData {
            id: 10,
            app_instance_id: "mac-1".into(),
            favorite: true,
            paste_appear_item: Some(text),
            paste_collection: PasteCollection::default(),
            paste_type: PasteType::TEXT.code,
            source: Some("Notes".into()),
            size: 5,
            hash: "hash-1".into(),
            paste_uuid: uuid.clone(),
            ..PasteData::default()
        };

        let encoded = serde_json::to_string(&paste).unwrap();
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "appInstanceId",
                "favorite",
                "pasteAppearItem",
                "pasteCollection",
                "pasteType",
                "source",
                "size",
                "hash",
                "pasteUuid",
            ]
        );
        assert_eq!(value["pasteUuid"].as_str(), Some(uuid.as_str()));

        let decoded: PasteData = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.paste_uuid, uuid);
        assert_eq!(decoded.id, 10);
        assert_eq!(decoded.source.as_deref(), Some("Notes"));

        // Legacy 9-field payload without pasteUuid gets a legacy-prefixed UUID v7 that is omitted
        // when re-encoded on the wire.
        let legacy_json = r#"{"id":42,"appInstanceId":"legacy-mac","favorite":false,"pasteCollection":{"pasteItems":[]},"pasteType":0,"source":null,"size":0,"hash":"h"}"#;
        let legacy_decoded: PasteData = serde_json::from_str(legacy_json).unwrap();
        assert!(PasteData::is_legacy_synthesized_paste_uuid(
            &legacy_decoded.paste_uuid
        ));
        let suffix = legacy_decoded
            .paste_uuid
            .strip_prefix(PasteData::LEGACY_LAN_UUID_PREFIX)
            .unwrap();
        assert!(PasteData::is_valid_uuid_v7(suffix));
        assert_eq!(serde_json::to_string(&legacy_decoded).unwrap(), legacy_json);

        // Malformed, null, blank, oversized, or spoofed legacy-prefixed wire values fall back to
        // a freshly generated legacy-prefixed UUID v7.
        let oversized = "a".repeat(PasteData::MAX_PASTE_UUID_LENGTH + 1);
        for invalid in [
            "null".to_owned(),
            r#""""#.to_owned(),
            r#""   ""#.to_owned(),
            format!(r#""{oversized}""#),
            format!(r#""legacy:{uuid}""#),
        ] {
            let raw = format!(
                r#"{{"id":7,"appInstanceId":"peer-1","favorite":false,"pasteCollection":{{"pasteItems":[]}},"pasteType":0,"source":null,"size":0,"hash":"h","pasteUuid":{invalid}}}"#
            );
            let parsed: PasteData = serde_json::from_str(&raw).unwrap();
            assert!(
                PasteData::is_legacy_synthesized_paste_uuid(&parsed.paste_uuid),
                "expected legacy fallback for {invalid}, got {}",
                parsed.paste_uuid
            );
            assert_ne!(parsed.paste_uuid, format!("legacy:{uuid}"));
        }

        // Reordered keys (pasteUuid first) still decode cleanly.
        let reordered = format!(
            r#"{{"pasteUuid":"  {uuid}  ","id":7,"appInstanceId":"peer-1","favorite":false,"pasteCollection":{{"pasteItems":[]}},"pasteType":0,"source":null,"size":0,"hash":"h"}}"#
        );
        let decoded_reordered: PasteData = serde_json::from_str(&reordered).unwrap();
        assert_eq!(decoded_reordered.paste_uuid, uuid);
    }

    #[test]
    fn stored_json_omits_paste_uuid_and_assigns_fresh_uuid_v7_on_import() {
        let original = PasteData {
            app_instance_id: "mac-backup".into(),
            paste_type: PasteType::TEXT.code,
            size: 4,
            hash: "h".into(),
            ..PasteData::default()
        };
        let stored = original.to_stored_json();
        let parsed_obj: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert!(parsed_obj.get("pasteUuid").is_none());

        let imported_a = PasteData::from_stored_json(&stored).unwrap();
        let imported_b = PasteData::from_stored_json(&stored).unwrap();
        assert!(PasteData::is_valid_uuid_v7(&imported_a.paste_uuid));
        assert!(PasteData::is_valid_uuid_v7(&imported_b.paste_uuid));
        assert_ne!(original.paste_uuid, imported_a.paste_uuid);
        assert_ne!(imported_a.paste_uuid, imported_b.paste_uuid);
    }
}
