//! MCP tools provider (1:1 port of Kotlin `McpToolProvider.kt`):
//! - `search_clipboard`
//! - `get_paste_item`
//! - `get_clipboard_stats`
//! - `list_tags`
//! - `add_to_clipboard`

use std::path::Path;
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::file_utils::{can_preview_image, format_bytes, get_file_info_tree};
use crosspaste_core::html::get_html_text;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::search_content::create_search_terms;
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::{PasteSearch, SqlPasteDao, SqlPasteTagDao};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crosspaste_core::paste::type_ids;

use super::formatter::{MAX_EDGE, MAX_IMAGES, McpPasteItemFormatter};
use super::protocol::{CallToolResult, ContentBlock, ToolAnnotations, ToolDescriptor};

/// Kotlin `DesktopTextTypePlugin.TEXT` identifier stored on MCP-created text items.
const MCP_TEXT_IDENTIFIER: &str = "text/plain";
/// Kotlin `DesktopImageTypePlugin.IMAGE` identifier stored on MCP-created image items.
const MCP_IMAGE_IDENTIFIER: &str = "image";

pub struct McpToolProvider {
    app_info: AppInfo,
    paste_dao: Arc<SqlPasteDao>,
    paste_tag_dao: Arc<SqlPasteTagDao>,
    formatter: Arc<McpPasteItemFormatter>,
}

impl McpToolProvider {
    pub fn new(
        app_info: AppInfo,
        paste_dao: Arc<SqlPasteDao>,
        paste_tag_dao: Arc<SqlPasteTagDao>,
        formatter: Arc<McpPasteItemFormatter>,
    ) -> Self {
        Self {
            app_info,
            paste_dao,
            paste_tag_dao,
            formatter,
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
                        "time, whether it came from a remote device) followed by the content: the text of ",
                        "text/html/rtf items, the URL and page title of links, hex and RGBA values of colors, or the ",
                        "absolute local paths of file/image items. Image items also return the images themselves ",
                        "(JPEG, or PNG when transparent; longest edge at most {}px; ",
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
                    "Pass a tag name to the 'tag' parameter of search_clipboard to find the items carrying it. ",
                    "This tool cannot create, rename or delete tags."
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
                    "and the item is not sent to other devices. Every call creates a new item, even for ",
                    "duplicate content, recorded with source 'MCP'. ",
                    "'type' defaults to 'text'; supported types: text, url, html, rtf, color, file, image. ",
                    "For file/image, 'content' must be the absolute path of an existing file on this machine ",
                    "(images: png, jpg, jpeg, gif, bmp, webp, heic, heif, tiff, svg); the file is referenced ",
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
            other => Err(format!("Unknown tool: {other}")),
        }
    }

    async fn search_clipboard(&self, arguments: Option<&Map<String, Value>>) -> CallToolResult {
        let query = primitive_string(arguments, "query").unwrap_or_default();
        let type_str = primitive_string(arguments, "type");
        let tag_name = primitive_string(arguments, "tag");
        let limit = primitive_string(arguments, "limit")
            .and_then(|s| s.parse::<i64>().ok())
            .map(|v| v.clamp(1, 100))
            .unwrap_or(20);

        let tag_id = if let Some(ref name) = tag_name {
            let tag_dao = self.paste_tag_dao.clone();
            let target_name = name.clone();
            let matched = tokio::task::spawn_blocking(move || {
                let tags = tag_dao.get_all_tags()?;
                Ok::<_, crosspaste_storage::Error>(
                    tags.into_iter()
                        .find(|t| t.name == target_name)
                        .map(|t| t.id),
                )
            })
            .await;
            match matched {
                Ok(Ok(Some(id))) => Some(id),
                Ok(Ok(None)) => {
                    return CallToolResult::error(format!(
                        "Error: no tag named '{name}'. Use list_tags to see available tags."
                    ));
                }
                Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
                Err(e) => return CallToolResult::error(format!("Error: {e}")),
            }
        } else {
            None
        };

        let paste_type = match type_str.as_deref() {
            Some(raw) => match find_paste_type(raw) {
                Some(pt) => Some(pt),
                None => {
                    let supported = PasteType::ALL
                        .iter()
                        .map(|t| t.name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    return CallToolResult::error(format!(
                        "Error: unknown type '{raw}'. Supported types: {supported}."
                    ));
                }
            },
            None => None,
        };

        let search_terms = if query.trim().is_empty() {
            Vec::new()
        } else {
            create_search_terms(&query)
        };

        let dao = self.paste_dao.clone();
        let results = tokio::task::spawn_blocking(move || {
            let mut search = PasteSearch::new(search_terms, limit);
            if let Some(pt) = paste_type {
                search.paste_type_list = vec![pt.code];
            }
            search.tag = tag_id;
            dao.search_paste_data(&search)
        })
        .await;

        let results = match results {
            Ok(Ok(items)) => items,
            Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
            Err(e) => return CallToolResult::error(format!("Error: {e}")),
        };

        if results.is_empty() {
            return CallToolResult::text("No clipboard items found.");
        }

        let mut text = format!("Found {} clipboard item(s):\n\n", results.len());
        for item in &results {
            text.push_str(&format!("--- ID: {} ---\n", item.id));
            text.push_str(&format!("Type: {}\n", item.paste_type().name));
            text.push_str(&format!(
                "Source: {}\n",
                item.source.as_deref().unwrap_or("unknown")
            ));
            text.push_str(&format!("Favorite: {}\n", item.favorite));
            text.push_str(&format!("Size: {} bytes\n", item.size));
            text.push_str(&format!("Created: {}\n", item.create_time));
            text.push_str(&format!(
                "Summary: {}\n\n",
                McpPasteItemFormatter::format_summary(item)
            ));
        }

        CallToolResult::text(text)
    }

    async fn get_paste_item(&self, arguments: Option<&Map<String, Value>>) -> CallToolResult {
        let id_value = arguments
            .and_then(|map| map.get("id"))
            .filter(|v| !v.is_null());
        let id = match id_value {
            None => None,
            Some(Value::Number(num)) => match num.as_i64() {
                Some(v) => Some(v),
                None => return CallToolResult::error("Error: 'id' must be a number."),
            },
            Some(Value::String(s)) => match s.parse::<i64>() {
                Ok(v) => Some(v),
                Err(_) => return CallToolResult::error("Error: 'id' must be a number."),
            },
            Some(_) => return CallToolResult::error("Error: 'id' must be a number."),
        };

        let paste_data = match id {
            None => match self.formatter.latest_paste_data().await {
                Ok(Some(item)) => item,
                Ok(None) => return CallToolResult::text("No clipboard items found."),
                Err(e) => return CallToolResult::error(format!("Error: {e}")),
            },
            Some(target_id) => {
                let dao = self.paste_dao.clone();
                match tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(target_id))
                    .await
                {
                    Ok(Ok(Some(item))) => item,
                    Ok(Ok(None)) => {
                        return CallToolResult::error(format!(
                            "No paste item found with ID: {target_id}"
                        ));
                    }
                    Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
                    Err(e) => return CallToolResult::error(format!("Error: {e}")),
                }
            }
        };

        if McpPasteItemFormatter::is_loading(&paste_data) {
            return CallToolResult::error(McpPasteItemFormatter::loading_message(&paste_data));
        }

        let mut content = vec![ContentBlock::Text {
            text: self.formatter.format_text(&paste_data),
        }];
        content.extend(self.formatter.encode_images(&paste_data).await);
        CallToolResult {
            content,
            is_error: None,
        }
    }

    async fn get_clipboard_stats(&self) -> CallToolResult {
        let dao = self.paste_dao.clone();
        let stats =
            match tokio::task::spawn_blocking(move || dao.get_paste_resource_info(None)).await {
                Ok(Ok(info)) => info,
                Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
                Err(e) => return CallToolResult::error(format!("Error: {e}")),
            };

        let text = format!(
            "Clipboard Statistics:\n\
             Total: {} items, {}\n\
             \n\
             By type:\n\
             \x20 Text:   {} items, {}\n\
             \x20 URL:    {} items, {}\n\
             \x20 HTML:   {} items, {}\n\
             \x20 RTF:    {} items, {}\n\
             \x20 Image:  {} items, {}\n\
             \x20 File:   {} items, {}\n\
             \x20 Color:  {} items, {}\n",
            stats.paste_count,
            format_bytes(stats.paste_size),
            stats.text_count,
            format_bytes(stats.text_size),
            stats.url_count,
            format_bytes(stats.url_size),
            stats.html_count,
            format_bytes(stats.html_size),
            stats.rtf_count,
            format_bytes(stats.rtf_size),
            stats.image_count,
            format_bytes(stats.image_size),
            stats.file_count,
            format_bytes(stats.file_size),
            stats.color_count,
            format_bytes(stats.color_size),
        );
        CallToolResult::text(text)
    }

    async fn list_tags(&self) -> CallToolResult {
        let tag_dao = self.paste_tag_dao.clone();
        let tags = match tokio::task::spawn_blocking(move || tag_dao.get_all_tags()).await {
            Ok(Ok(tags)) => tags,
            Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
            Err(e) => return CallToolResult::error(format!("Error: {e}")),
        };

        if tags.is_empty() {
            return CallToolResult::text("No tags found.");
        }
        let mut text = format!("Tags ({}):\n", tags.len());
        for tag in tags {
            text.push_str(&format!("  - [{}] {}\n", tag.id, tag.name));
        }
        CallToolResult::text(text)
    }

    async fn add_to_clipboard(&self, arguments: Option<&Map<String, Value>>) -> CallToolResult {
        let content = primitive_string(arguments, "content");
        let type_str = primitive_string(arguments, "type")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "text".to_owned());

        let Some(content) = content.filter(|s| !s.trim().is_empty()) else {
            return CallToolResult::error(
                "Error: 'content' parameter is required and must not be blank.",
            );
        };

        let app_instance_id = self.app_info.app_instance_id.clone();
        let dao = self.paste_dao.clone();
        let type_for_msg = type_str.clone();

        let created = tokio::task::spawn_blocking(move || {
            let paste_data = build_paste_data(&app_instance_id, &content, &type_str)?;
            let id = dao
                .create_paste_data(&paste_data, Some(paste_state::LOADED))
                .map_err(|e| e.to_string())?;
            Ok::<i64, String>(id)
        })
        .await;

        match created {
            Ok(Ok(id)) => CallToolResult::text(format!(
                "Successfully added to clipboard with ID: {id} (type: {type_for_msg})"
            )),
            Ok(Err(msg)) => CallToolResult::error(format!("Error: {msg}")),
            Err(e) => CallToolResult::error(format!("Error: {e}")),
        }
    }
}

fn build_paste_data(
    app_instance_id: &str,
    content: &str,
    item_type: &str,
) -> Result<PasteData, String> {
    let (paste_item, paste_type) = match item_type {
        "url" => {
            let item = PasteItem::Url(create::url(vec![type_ids::URL.to_owned()], content, None));
            if !item.is_valid() {
                return Err("Invalid URL content: URL must not be blank.".to_owned());
            }
            (item, PasteType::URL)
        }
        "html" => {
            let extracted = get_html_text(content);
            if extracted.as_deref().is_none_or(|s| s.trim().is_empty()) {
                return Err(
                    "Invalid HTML content: cannot extract text from the provided HTML.".to_owned(),
                );
            }
            (
                PasteItem::Html(create::html(
                    vec![type_ids::HTML_ID.to_owned()],
                    content.to_owned(),
                    None,
                )),
                PasteType::HTML,
            )
        }
        "rtf" => {
            if !content.trim_start().starts_with("{\\rtf") {
                return Err("Invalid RTF content: must start with '{\\rtf'.".to_owned());
            }
            (
                PasteItem::Rtf(create::rtf(
                    vec![type_ids::RTF_ID.to_owned()],
                    content.to_owned(),
                    None,
                )),
                PasteType::RTF,
            )
        }
        "color" => {
            let argb = to_color(content).ok_or_else(|| {
                format!(
                    "Invalid color value: '{content}'. Supported formats: #RGB, #RRGGBB, #RRGGBBAA, rgb(), rgba(), hsl(), hsla(), CSS color names."
                )
            })?;
            (
                PasteItem::Color(create::color(Vec::new(), argb, None)),
                PasteType::COLOR,
            )
        }
        "file" => create_file_paste_item(content, PasteType::FILE, "File")?,
        "image" => {
            let path = Path::new(content);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !can_preview_image(&ext) {
                return Err(format!(
                    "Unsupported image format: '{ext}'. Supported: png, jpg, jpeg, gif, bmp, webp, heic, heif, tiff, svg."
                ));
            }
            create_file_paste_item(content, PasteType::IMAGE, "Image file")?
        }
        _ => (
            PasteItem::Text(create::text(
                vec![MCP_TEXT_IDENTIFIER.to_owned()],
                content.to_owned(),
                None,
            )),
            PasteType::TEXT,
        ),
    };

    let size = paste_item.size();
    let hash = paste_item.hash().to_owned();
    let paste_data = PasteData {
        id: -1,
        app_instance_id: app_instance_id.to_owned(),
        favorite: false,
        paste_appear_item: Some(paste_item),
        paste_collection: PasteCollection::default(),
        paste_type: paste_type.code,
        source: Some("MCP".to_owned()),
        size,
        hash,
        create_time: now_epoch_millis(),
        paste_search_content: None,
        paste_state: paste_state::LOADED,
        remote: false,
    };
    if !paste_data.is_valid() {
        return Err(format!(
            "Invalid {item_type} content: item cannot be stored in clipboard history."
        ));
    }
    Ok(paste_data)
}

fn create_file_paste_item(
    file_path: &str,
    paste_type: PasteType,
    not_found_label: &str,
) -> Result<(PasteItem, PasteType), String> {
    let path = Path::new(file_path);
    if !path.is_absolute() {
        return Err(format!("'{file_path}' is not an absolute path."));
    }
    let parent = path.parent();
    let metadata = std::fs::metadata(path).ok();
    let (Some(parent), Some(metadata)) = (parent, metadata) else {
        return Err(format!("{not_found_label} not found: '{file_path}'."));
    };
    if paste_type == PasteType::IMAGE && metadata.is_dir() {
        return Err(format!("'{file_path}' is a directory, not an image file."));
    }
    if metadata.is_file() && metadata.len() == 0 {
        return Err(format!(
            "{not_found_label} '{file_path}' is empty and cannot be added to clipboard."
        ));
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{not_found_label} not found: '{file_path}'."))?
        .to_owned();
    let tree = get_file_info_tree(path)
        .map_err(|e| format!("Cannot read {not_found_label} '{file_path}': {e}"))?;
    let mut tree_map = IndexMap::new();
    tree_map.insert(file_name.clone(), tree);
    let base_path = Some(parent.to_string_lossy().into_owned());
    let relative_path_list = vec![file_name];
    let item = if paste_type == PasteType::IMAGE {
        PasteItem::Images(create::files(
            vec![MCP_IMAGE_IDENTIFIER.to_owned()],
            base_path,
            relative_path_list,
            tree_map,
            None,
        ))
    } else {
        PasteItem::Files(create::files(
            vec![type_ids::FILE_LIST_ID.to_owned()],
            base_path,
            relative_path_list,
            tree_map,
            None,
        ))
    };
    if !item.is_valid() {
        return Err(format!(
            "{not_found_label} '{file_path}' is empty and cannot be added to clipboard."
        ));
    }
    Ok((item, paste_type))
}

fn find_paste_type(name: &str) -> Option<PasteType> {
    PasteType::ALL
        .into_iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
}

fn primitive_string(arguments: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    match arguments?.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_paste_data_rejects_empty_files_empty_dirs_and_control_only_urls() {
        let dir = tempfile::tempdir().unwrap();
        let empty_dir = dir.path().join("empty_dir");
        std::fs::create_dir(&empty_dir).unwrap();
        let empty_file = dir.path().join("empty.txt");
        std::fs::write(&empty_file, b"").unwrap();
        let empty_png = dir.path().join("empty.png");
        std::fs::write(&empty_png, b"").unwrap();

        assert!(
            build_paste_data("inst", empty_dir.to_str().unwrap(), "file").is_err(),
            "empty directory must be rejected"
        );
        assert!(
            build_paste_data("inst", empty_file.to_str().unwrap(), "file").is_err(),
            "0-byte file must be rejected"
        );
        assert!(
            build_paste_data("inst", empty_png.to_str().unwrap(), "image").is_err(),
            "0-byte image must be rejected"
        );
        #[cfg(unix)]
        {
            let empty_file_link = dir.path().join("alias.txt");
            std::os::unix::fs::symlink(&empty_file, &empty_file_link).unwrap();
            assert!(
                build_paste_data("inst", empty_file_link.to_str().unwrap(), "file").is_err(),
                "symlink to 0-byte file must be rejected"
            );
            let empty_png_link = dir.path().join("alias.png");
            std::os::unix::fs::symlink(&empty_png, &empty_png_link).unwrap();
            assert!(
                build_paste_data("inst", empty_png_link.to_str().unwrap(), "image").is_err(),
                "symlink to 0-byte image must be rejected"
            );
        }
        assert!(
            !"\u{001C}\u{001F}".trim().is_empty(),
            "Rust str::trim leaves ASCII separators intact"
        );
        assert!(
            build_paste_data("inst", "\u{001C}\u{001F}", "url").is_err(),
            "ASCII-separator-only URL trimming to empty via kotlin_trim must be rejected"
        );
    }
}
