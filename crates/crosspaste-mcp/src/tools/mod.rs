//! MCP tools provider:
//! - `search_clipboard`
//! - `get_paste_item`
//! - `get_clipboard_stats`
//! - `list_tags`
//! - `add_to_clipboard`
//! - `edit_paste_item`
//! - `delete_paste_item`
//! - `add_tag_to_paste`
//! - `remove_tag_from_paste`
//! - `list_devices`
//! - `sync_paste_to_device`

mod clipboard;
mod devices;
mod mutate;
mod tags;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use serde_json::{Map, Value, json};

use super::bridge::McpAppBridge;
use super::formatter::{MAX_EDGE, MAX_IMAGES, McpPasteItemFormatter};
use super::protocol::{CallToolResult, ToolAnnotations, ToolDescriptor};

pub struct McpToolProvider {
    pub(super) app_info: AppInfo,
    pub(super) paste_dao: Arc<SqlPasteDao>,
    pub(super) paste_tag_dao: Arc<SqlPasteTagDao>,
    pub(super) sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    pub(super) path_provider: Arc<UserDataPathProvider>,
    pub(super) formatter: Arc<McpPasteItemFormatter>,
    pub(super) app_bridge: Option<Arc<dyn McpAppBridge>>,
}

impl McpToolProvider {
    pub fn new(
        app_info: AppInfo,
        paste_dao: Arc<SqlPasteDao>,
        paste_tag_dao: Arc<SqlPasteTagDao>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
        path_provider: Arc<UserDataPathProvider>,
        formatter: Arc<McpPasteItemFormatter>,
        app_bridge: Option<Arc<dyn McpAppBridge>>,
    ) -> Self {
        Self {
            app_info,
            paste_dao,
            paste_tag_dao,
            sync_runtime_info_dao,
            path_provider,
            formatter,
            app_bridge,
        }
    }

    pub fn list_tools(&self) -> Vec<ToolDescriptor> {
        vec![
            ToolDescriptor {
                name: "search_clipboard".to_owned(),
                description: concat!(
                    "Search or browse the local clipboard history. Read-only. ",
                    "Returns up to 'limit' items (default 20, max 100), newest first, each with its numeric ID, ",
                    "type, source app, favorite flag, size, creation time and a one-line summary; ",
                    "pass an ID to get_paste_item for the full content. ",
                    "Omit 'query' to list the most recent items; otherwise every keyword must match ",
                    "as a prefix of a word in the item's searchable text. ",
                    "'type' and 'tag' narrow the results and can be combined; tag names come from list_tags. ",
                    "An unknown 'type' or 'tag' returns an error rather than an empty list. ",
                    "Use get_clipboard_stats for counts only and add_to_clipboard to create items."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Space-separated keywords, prefix-matched (e.g. 'invoice 2026'). Omit or leave empty to list recent items."
                        },
                        "type": {
                            "type": "string",
                            "description": "Only return items of this type: text, link, image, rtf, html, color, file (case-insensitive; note that URLs are type 'link')."
                        },
                        "tag": {
                            "type": "string",
                            "description": "Only return items carrying this tag, by exact tag name as shown by list_tags (e.g. 'Favorite')."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum number of results, 1-100 (default 20; out-of-range values are clamped)"
                        }
                    }
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "get_paste_item".to_owned(),
                description: format!(
                    concat!(
                        "Return the full content and metadata of one clipboard history item. Read-only. ",
                        "Omit 'id' to get the most recent item (what the user just copied); otherwise pass an ID ",
                        "from search_clipboard or add_to_clipboard. ",
                        "Output starts with a plain-text header (ID, type, source app, favorite flag, size, creation ",
                        "time, whether it came from a remote device, content hash, and any custom title or tags) ",
                        "followed by the content: the text of text/html/rtf items, the URL and page title of links, ",
                        "hex and RGBA values of colors, or the absolute local paths of file/image items. Image items ",
                        "also return the images themselves (JPEG, or PNG when transparent; longest edge at most {}px; ",
                        "first {} images). ",
                        "Returns an error if 'id' is not a number or matches no existing item, or if the item ",
                        "is still being saved (retry shortly)."
                    ),
                    MAX_EDGE, MAX_IMAGES
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "integer",
                            "description": "Numeric ID of the clipboard item, as reported by search_clipboard or add_to_clipboard. Omit to get the most recent item."
                        }
                    }
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "get_clipboard_stats".to_owned(),
                description: concat!(
                    "Report how much is stored in the local clipboard history. Read-only, no parameters. ",
                    "Returns plain text with the total item count and total size, then the count and size ",
                    "for each type (text, URL, HTML, RTF, image, file, color); ",
                    "sizes are human-readable (e.g. 1.2 MB). ",
                    "Use it for an overview only: use search_clipboard to see the items themselves ",
                    "and list_tags to see tags."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {}
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "list_tags".to_owned(),
                description: concat!(
                    "List every tag defined in the local clipboard history. Read-only, no parameters. ",
                    "Tags are user-created labels (e.g. 'Favorite') attached to clipboard items. ",
                    "Returns plain text with the tag count followed by one line per tag, in the user's ",
                    "configured order, showing its numeric ID and name, or 'No tags found.' when there are none. ",
                    "Pass a tag name to search_clipboard, or pass a tag ID/name to add_tag_to_paste and ",
                    "remove_tag_from_paste. This tool cannot create, rename or delete tag definitions."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {}
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "add_to_clipboard".to_owned(),
                description: concat!(
                    "Create a new item in the local clipboard history. ",
                    "This only appends to CrossPaste's history: it does not change the system clipboard ",
                    "and the item is not automatically sent to other devices (use sync_paste_to_device ",
                    "to send an item explicitly). Every call creates a new item, even for ",
                    "duplicate content, recorded with source 'MCP'. ",
                    "'type' defaults to 'text'; supported types: text, url, html, rtf, color, file, image. ",
                    "For file/image, 'content' must be the absolute path of an existing regular file (or regular directory for 'file') ",
                    "outside CrossPaste's own data/config directories (symbolic links and special files are rejected; ",
                    "images: png, jpg, jpeg, gif, bmp, webp, heic, heif, tiff, svg); the file is referenced ",
                    "by path, not copied. For color, 'content' may be #RGB, #RRGGBB, #RRGGBBAA, rgb(), rgba(), ",
                    "hsl(), hsla() or a CSS color name. html must contain extractable text and rtf must start ",
                    "with '{\\rtf'. On success returns the new item's ID (usable with get_paste_item); ",
                    "on invalid input returns an error and nothing is stored."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "content": {
                            "type": "string",
                            "description": "The content to store, interpreted according to 'type': plain text, a URL, an HTML or RTF document, a color value (e.g. #FF0000), or the absolute path of a file/image. Must not be blank."
                        },
                        "type": {
                            "type": "string",
                            "description": "Content type: 'text' (default), 'url', 'html', 'rtf', 'color', 'file', 'image'. Unrecognized values are treated as 'text'."
                        }
                    },
                    "required": ["content"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(false),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "edit_paste_item".to_owned(),
                description: concat!(
                    "Edit an existing loaded clipboard history item in place. ",
                    "Requires an explicit positive numeric 'id' and at least one of 'content' or 'title'. ",
                    "'content' updates the stored content of text, link (URL), html, rtf, or color items ",
                    "(file and image items cannot have their content edited as text); ",
                    "URL edits validate the scheme/syntax and refresh link preview metadata when the URL changes. ",
                    "'title' sets the user-edited display label on any loaded item type (including files and images). ",
                    "Optionally pass 'expected_hash' (from get_paste_item) for optimistic concurrency control; ",
                    "the update fails with a conflict error if the item changed concurrently. ",
                    "Only modifies local history; does not touch the system clipboard or sync to other devices."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "integer",
                            "description": "Positive numeric ID of the clipboard item to edit."
                        },
                        "content": {
                            "type": "string",
                            "description": "New content for text, link/url, html, rtf, or color items. Must not be blank."
                        },
                        "title": {
                            "type": "string",
                            "description": "New user-edited display title for the item. Must not be blank."
                        },
                        "expected_hash": {
                            "type": "string",
                            "description": "Optional content hash from get_paste_item to guard against concurrent edits."
                        }
                    },
                    "required": ["id"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "delete_paste_item".to_owned(),
                description: concat!(
                    "Soft-delete a single clipboard history item by its explicit numeric ID. ",
                    "Marks the item as deleted and schedules managed-storage reclamation without deleting ",
                    "external user files referenced by path. Never defaults to the latest item; ",
                    "returns an error if 'id' is invalid, missing, or already deleted."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "integer",
                            "description": "Positive numeric ID of the clipboard item to delete."
                        }
                    },
                    "required": ["id"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(true),
                    idempotent_hint: Some(false),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "add_tag_to_paste".to_owned(),
                description: concat!(
                    "Attach an existing user tag to a clipboard history item. Idempotent. ",
                    "Requires 'paste_id' and at least one of 'tag_id' or 'tag' (exact name from list_tags); ",
                    "if both 'tag_id' and 'tag' are given they must refer to the same tag. ",
                    "Validates both the live paste and existing tag atomically; cannot create new tag definitions."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "paste_id": {
                            "type": "integer",
                            "description": "Positive numeric ID of the clipboard item."
                        },
                        "tag_id": {
                            "type": "integer",
                            "description": "Positive numeric ID of an existing tag from list_tags."
                        },
                        "tag": {
                            "type": "string",
                            "description": "Exact name of an existing tag from list_tags (alternative to tag_id)."
                        }
                    },
                    "required": ["paste_id"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "remove_tag_from_paste".to_owned(),
                description: concat!(
                    "Detach an existing user tag from a clipboard history item. Idempotent. ",
                    "Requires 'paste_id' and at least one of 'tag_id' or 'tag' (exact name from list_tags); ",
                    "if both 'tag_id' and 'tag' are given they must refer to the same tag. ",
                    "Validates both the live paste and existing tag atomically; does not delete the tag definition."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "paste_id": {
                            "type": "integer",
                            "description": "Positive numeric ID of the clipboard item."
                        },
                        "tag_id": {
                            "type": "integer",
                            "description": "Positive numeric ID of an existing tag from list_tags."
                        },
                        "tag": {
                            "type": "string",
                            "description": "Exact name of an existing tag from list_tags (alternative to tag_id)."
                        }
                    },
                    "required": ["paste_id"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "list_devices".to_owned(),
                description: concat!(
                    "List known paired sync devices with their ID, display name, platform, app version, ",
                    "connection state, and send/receive permissions. Read-only. ",
                    "Set 'connected_only' to true to show only currently connected devices. ",
                    "Pass a device's ID to sync_paste_to_device to send a local clipboard item to that device."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "connected_only": {
                            "type": "boolean",
                            "description": "When true, only return devices whose connection state is 'connected' (default false)."
                        }
                    }
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(true),
                    open_world_hint: Some(false),
                }),
            },
            ToolDescriptor {
                name: "sync_paste_to_device".to_owned(),
                description: concat!(
                    "Explicitly send one local, loaded clipboard history item to a single connected paired device. ",
                    "Requires both 'paste_id' and 'device_id' (from list_devices). ",
                    "Refuses remote items, still-loading or deleted items, self-sync, unknown or disconnected devices, ",
                    "devices with outbound sending disabled, items blocked by configured sync content-type or file-size policies, ",
                    "and file/image sends to browser extensions. ",
                    "Routes text/url/html/rtf/color items through live sync and file/image items through file push."
                )
                .to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "paste_id": {
                            "type": "integer",
                            "description": "Positive numeric ID of the local clipboard item to send."
                        },
                        "device_id": {
                            "type": "string",
                            "description": "Target device's app_instance_id as shown by list_devices."
                        }
                    },
                    "required": ["paste_id", "device_id"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(false),
                    destructive_hint: Some(false),
                    idempotent_hint: Some(false),
                    open_world_hint: Some(true),
                }),
            },
        ]
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Option<&Map<String, Value>>,
    ) -> Result<CallToolResult, String> {
        match name {
            "search_clipboard" => Ok(self.search_clipboard(arguments).await),
            "get_paste_item" => Ok(self.get_paste_item(arguments).await),
            "get_clipboard_stats" => Ok(self.get_clipboard_stats().await),
            "list_tags" => Ok(self.list_tags().await),
            "add_to_clipboard" => Ok(self.add_to_clipboard(arguments).await),
            "edit_paste_item" => Ok(self.edit_paste_item(arguments).await),
            "delete_paste_item" => Ok(self.delete_paste_item(arguments).await),
            "add_tag_to_paste" => Ok(self.add_tag_to_paste(arguments).await),
            "remove_tag_from_paste" => Ok(self.remove_tag_from_paste(arguments).await),
            "list_devices" => Ok(self.list_devices(arguments).await),
            "sync_paste_to_device" => Ok(self.sync_paste_to_device(arguments).await),
            other => Err(format!("Unknown tool: {other}")),
        }
    }
}

pub(super) fn primitive_string(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Option<String> {
    match arguments?.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

pub(super) fn required_positive_i64(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Result<i64, String> {
    match optional_positive_i64(arguments, key)? {
        Some(v) => Ok(v),
        None => Err(format!(
            "Error: '{key}' is required and must be a positive integer."
        )),
    }
}

pub(super) fn optional_positive_i64(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Result<Option<i64>, String> {
    let Some(value) = arguments.and_then(|map| map.get(key)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let parsed = match value {
        Value::Number(num) => num.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    match parsed {
        Some(v) if v > 0 => Ok(Some(v)),
        _ => Err(format!("Error: '{key}' must be a positive integer.")),
    }
}

pub(super) fn optional_string(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(value) = arguments.and_then(|map| map.get(key)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    match value {
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("Error: '{key}' must be a string.")),
    }
}

pub(super) fn required_non_blank_string(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Result<String, String> {
    let Some(raw) = optional_string(arguments, key)? else {
        return Err(format!(
            "Error: '{key}' parameter is required and must not be blank."
        ));
    };
    if raw.trim().is_empty() {
        return Err(format!(
            "Error: '{key}' parameter is required and must not be blank."
        ));
    }
    Ok(raw)
}

pub(super) fn optional_bool(
    arguments: Option<&Map<String, Value>>,
    key: &str,
) -> Result<Option<bool>, String> {
    let Some(value) = arguments.and_then(|map| map.get(key)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    match value {
        Value::Bool(b) => Ok(Some(*b)),
        _ => Err(format!("Error: '{key}' must be a boolean.")),
    }
}
