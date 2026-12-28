//! Versioned plaintext JSON manifest carried inside `CloudEnvelope` v1 (`blobIdx = -1`) and
//! optional `CloudBlobKind::Payload` large non-file blob bodies (`blob 0`).
//!
//! Wire format matches `crosspaste-mobile` `CloudItemPayloadV1` and
//! `tests/fixtures/cloud-envelope-vectors.json` byte for byte (`explicitNulls = false` so omitted
//! `extraInfo` fields on `PasteItem` do not emit `"extraInfo":null`).

use std::collections::HashSet;

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::base64_decode;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem};
use crosspaste_core::platform::Platform;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{
    CloudEnvelopeError, CloudEnvelopeErrorReason, DEFAULT_CHUNK_SIZE_BYTES, MAX_CHUNK_SIZE_BYTES,
    MAX_THUMBNAIL_BYTES, MIN_CHUNK_SIZE_BYTES, is_valid_sha256_hex,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CloudBlobKind {
    #[serde(rename = "payload")]
    Payload,
    #[serde(rename = "file")]
    File,
    #[serde(rename = "image")]
    Image,
    #[serde(rename = "archive")]
    Archive,
}

/// Metadata for one encrypted R2 blob belonging to a cloud clipboard item (`blobIdx >= 0`,
/// encrypted with `CloudEnvelope` v2 streaming chunked AEAD).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBlobDescriptor {
    pub idx: i32,
    pub file_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub size: i64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub kind: CloudBlobKind,
    #[serde(default = "default_chunk_size")]
    pub chunk_size: u32,
}

impl CloudBlobDescriptor {
    pub fn validate(&self) -> Result<(), CloudEnvelopeError> {
        if self.idx < 0 {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("blob idx must be non-negative, got {}", self.idx),
            ));
        }
        if self.file_name.trim().is_empty() {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("blob fileName must not be blank (idx={})", self.idx),
            ));
        }
        if self.size < 0 {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!(
                    "blob size must be non-negative, got {} (idx={})",
                    self.size, self.idx
                ),
            ));
        }
        if !is_valid_sha256_hex(&self.sha256) {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("blob sha256 must be 64 hex characters (idx={})", self.idx),
            ));
        }
        if self.chunk_size < MIN_CHUNK_SIZE_BYTES || self.chunk_size > MAX_CHUNK_SIZE_BYTES {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidChunkSize,
                format!(
                    "blob chunkSize out of allowed range {MIN_CHUNK_SIZE_BYTES}..={MAX_CHUNK_SIZE_BYTES}: {} (idx={})",
                    self.chunk_size, self.idx
                ),
            ));
        }
        Ok(())
    }
}

/// Versioned JSON manifest carried as the plaintext of `CloudEnvelope` v1 (`blobIdx = -1`) inside
/// `inlineCipher`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudItemPayloadV1 {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub paste_uuid: String,
    pub paste_type: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub size: i64,
    pub hash: String,
    pub origin_create_time: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_scope: Option<CloudTargetScope>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_paste_item_no_null_extra",
        deserialize_with = "deserialize_opt_paste_item"
    )]
    pub appear_item: Option<PasteItem>,
    #[serde(
        default,
        serialize_with = "serialize_collection_no_null_extra",
        deserialize_with = "deserialize_collection"
    )]
    pub collection: PasteCollection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_base64: Option<String>,
    #[serde(default)]
    pub blobs: Vec<CloudBlobDescriptor>,
    /// Optional content revision stamped onto lightweight `CloudBlobKind::Payload` manifests
    /// (where `appear_item` is omitted from `inlineCipher` and stored in `blob 0`). Allows
    /// recipient-scope `PATCH` merges to distinguish real in-place content edits (which always
    /// increment `content_revision`) from local display-metadata updates such as card renames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_revision: Option<u64>,
}

impl CloudItemPayloadV1 {
    pub const SCHEMA_VERSION: u32 = 1;

    /// Returns the content revision carried by this manifest, preferring the explicit top-level
    /// `content_revision` (used for lightweight `CloudBlobKind::Payload` manifests where
    /// `appear_item` is omitted) and falling back to `appear_item.content_revision()`.
    pub fn effective_content_revision(&self) -> u64 {
        let top = self.content_revision.unwrap_or(0);
        let appear = self
            .appear_item
            .as_ref()
            .map_or(0, PasteItem::content_revision);
        top.max(appear)
    }

    /// Effective recipient filter. An omitted or `None` `target_scope` is equivalent to
    /// [`CloudTargetScope::All`].
    pub fn effective_target_scope(&self) -> &CloudTargetScope {
        static ALL: CloudTargetScope = CloudTargetScope::All;
        self.target_scope.as_ref().unwrap_or(&ALL)
    }

    pub fn matches_target(&self, app_instance_id: &str, platform: &Platform) -> bool {
        self.effective_target_scope()
            .matches(app_instance_id, platform)
    }

    pub fn matches_target_platform_name(&self, app_instance_id: &str, platform_name: &str) -> bool {
        self.effective_target_scope()
            .matches_platform_name(app_instance_id, platform_name)
    }

    pub fn validate(&self) -> Result<(), CloudEnvelopeError> {
        if self.schema_version != Self::SCHEMA_VERSION {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::UnsupportedVersion,
                format!(
                    "unsupported CloudItemPayloadV1 schemaVersion={} (expected {})",
                    self.schema_version,
                    Self::SCHEMA_VERSION
                ),
            ));
        }
        if self.paste_uuid.trim().is_empty()
            || self.paste_uuid.len() > PasteData::MAX_PASTE_UUID_LENGTH
        {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("invalid pasteUuid length={}", self.paste_uuid.len()),
            ));
        }
        if self.size < 0 {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("payload size must be non-negative, got {}", self.size),
            ));
        }
        if self.origin_create_time < 0 {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!(
                    "payload originCreateTime must be non-negative, got {}",
                    self.origin_create_time
                ),
            ));
        }
        if let Some(encoded) = &self.thumbnail_base64 {
            let decoded = base64_decode(encoded).map_err(|err| {
                CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::InvalidPayload,
                    format!("thumbnailBase64 is not valid Base64: {err}"),
                )
            })?;
            if decoded.len() > MAX_THUMBNAIL_BYTES {
                return Err(CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::InvalidPayload,
                    format!(
                        "thumbnailBase64 decoded size {} exceeds max {MAX_THUMBNAIL_BYTES} bytes",
                        decoded.len()
                    ),
                ));
            }
        }
        let mut seen_blob_indices = HashSet::with_capacity(self.blobs.len());
        for blob in &self.blobs {
            blob.validate()?;
            if !seen_blob_indices.insert(blob.idx) {
                return Err(CloudEnvelopeError::new(
                    CloudEnvelopeErrorReason::InvalidPayload,
                    format!("duplicate blob idx={} in CloudItemPayloadV1", blob.idx),
                ));
            }
        }
        Ok(())
    }

    pub fn encode_to_json(&self) -> Result<String, CloudEnvelopeError> {
        self.validate()?;
        serde_json::to_string(self).map_err(|err| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("failed to encode CloudItemPayloadV1 JSON: {err}"),
            )
        })
    }

    pub fn decode_from_json(raw: &str) -> Result<Self, CloudEnvelopeError> {
        let payload: Self = serde_json::from_str(raw).map_err(|err| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("failed to decode CloudItemPayloadV1 JSON: {err}"),
            )
        })?;
        payload.validate()?;
        Ok(payload)
    }

    pub fn encode_blobs_to_json(&self) -> Result<String, CloudEnvelopeError> {
        serde_json::to_string(&self.blobs).map_err(|err| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("failed to encode CloudBlobDescriptor list: {err}"),
            )
        })
    }
}

/// Plaintext JSON body stored in a `CloudBlobKind::Payload` R2 blob (`blob 0`) when a non-file
/// item (`TEXT` / `URL` / `HTML` / `RTF` / `COLOR`) exceeds the 64 KiB encrypted `inlineCipher`
/// limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudLargePayloadBodyV1 {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(
        serialize_with = "serialize_paste_item_no_null_extra",
        deserialize_with = "PasteItem::deserialize"
    )]
    pub appear_item: PasteItem,
    #[serde(
        default,
        serialize_with = "serialize_collection_no_null_extra",
        deserialize_with = "deserialize_collection"
    )]
    pub collection: PasteCollection,
}

impl CloudLargePayloadBodyV1 {
    pub fn encode_to_json(&self) -> Result<String, CloudEnvelopeError> {
        if self.schema_version != CloudItemPayloadV1::SCHEMA_VERSION {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::UnsupportedVersion,
                format!(
                    "unsupported CloudLargePayloadBodyV1 schemaVersion={}",
                    self.schema_version
                ),
            ));
        }
        serde_json::to_string(self).map_err(|err| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("failed to encode CloudLargePayloadBodyV1 JSON: {err}"),
            )
        })
    }

    pub fn decode_from_json(raw: &str) -> Result<Self, CloudEnvelopeError> {
        let body: Self = serde_json::from_str(raw).map_err(|err| {
            CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::InvalidPayload,
                format!("failed to decode CloudLargePayloadBodyV1 JSON: {err}"),
            )
        })?;
        if body.schema_version != CloudItemPayloadV1::SCHEMA_VERSION {
            return Err(CloudEnvelopeError::new(
                CloudEnvelopeErrorReason::UnsupportedVersion,
                format!(
                    "unsupported CloudLargePayloadBodyV1 schemaVersion={}",
                    body.schema_version
                ),
            ));
        }
        Ok(body)
    }
}

fn default_schema_version() -> u32 {
    CloudItemPayloadV1::SCHEMA_VERSION
}

fn default_chunk_size() -> u32 {
    DEFAULT_CHUNK_SIZE_BYTES
}

/// Converts a `PasteItem` to JSON Value while omitting `"extraInfo": null` when `extra_info` is
/// `None` (matching Kotlin's `CloudItemPayloadV1` serializer with `explicitNulls = false`) and
/// keeping exact field order via `serde_json/preserve_order`.
fn paste_item_to_cloud_value(item: &PasteItem) -> Result<Value, serde_json::Error> {
    let mut value = serde_json::to_value(item)?;
    if item.extra_info().is_none()
        && let Value::Object(map) = &mut value
        && matches!(map.get("extraInfo"), Some(Value::Null))
    {
        map.shift_remove("extraInfo");
    }
    Ok(value)
}

fn serialize_paste_item_no_null_extra<S: Serializer>(
    item: &PasteItem,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let value = paste_item_to_cloud_value(item).map_err(serde::ser::Error::custom)?;
    value.serialize(serializer)
}

fn serialize_opt_paste_item_no_null_extra<S: Serializer>(
    item: &Option<PasteItem>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match item {
        Some(item) => serialize_paste_item_no_null_extra(item, serializer),
        None => serializer.serialize_none(),
    }
}

fn deserialize_opt_paste_item<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PasteItem>, D::Error> {
    Option::<PasteItem>::deserialize(deserializer)
}

fn serialize_collection_no_null_extra<S: Serializer>(
    collection: &PasteCollection,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let items: Vec<Value> = collection
        .paste_items
        .iter()
        .map(paste_item_to_cloud_value)
        .collect::<Result<_, _>>()
        .map_err(serde::ser::Error::custom)?;
    let mut obj = serde_json::Map::with_capacity(1);
    obj.insert("pasteItems".to_owned(), Value::Array(items));
    Value::Object(obj).serialize(serializer)
}

fn deserialize_collection<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PasteCollection, D::Error> {
    PasteCollection::deserialize(deserializer)
}
