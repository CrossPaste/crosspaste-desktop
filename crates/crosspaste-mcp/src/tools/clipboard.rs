//! Read and creation tools for clipboard history (`search_clipboard`, `get_paste_item`,
//! `get_clipboard_stats`, `add_to_clipboard`).

use std::path::{Path, PathBuf};

use crosspaste_core::file_utils::{
    FileInfoTreeLimits, can_preview_image, format_bytes, get_file_info_tree_bounded,
};
use crosspaste_core::html::get_html_text;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::search_content::create_search_terms;
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteTag, PasteType, create, paste_state, type_ids,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::PasteSearch;
use crosspaste_storage::path::is_inside;
use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::formatter::McpPasteItemFormatter;
use crate::protocol::{CallToolResult, ContentBlock};

use super::{McpToolProvider, primitive_string};

/// Kotlin `DesktopTextTypePlugin.TEXT` identifier stored on MCP-created text items.
const MCP_TEXT_IDENTIFIER: &str = "text/plain";
/// Kotlin `DesktopImageTypePlugin.IMAGE` identifier stored on MCP-created image items.
const MCP_IMAGE_IDENTIFIER: &str = "image";

/// Maximum directory recursion depth indexed by MCP `add_to_clipboard(type="file")`.
pub(super) const MCP_FILE_TREE_MAX_DEPTH: usize = 32;
/// Maximum total filesystem entries (files + directories) indexed by MCP `add_to_clipboard`.
pub(super) const MCP_FILE_TREE_MAX_ENTRIES: usize = 1_000;
/// Maximum single regular file size hashed by MCP `add_to_clipboard` (256 MiB).
pub(super) const MCP_FILE_TREE_MAX_SINGLE_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum cumulative bytes hashed across a directory tree by MCP `add_to_clipboard` (256 MiB).
pub(super) const MCP_FILE_TREE_MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

const MCP_FILE_TREE_LIMITS: FileInfoTreeLimits = FileInfoTreeLimits {
    max_depth: MCP_FILE_TREE_MAX_DEPTH,
    max_entries: MCP_FILE_TREE_MAX_ENTRIES,
    max_single_file_bytes: MCP_FILE_TREE_MAX_SINGLE_FILE_BYTES,
    max_total_bytes: MCP_FILE_TREE_MAX_TOTAL_BYTES,
};

impl McpToolProvider {
    pub(super) async fn search_clipboard(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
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

    pub(super) async fn get_paste_item(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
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

        let tag_dao = self.paste_tag_dao.clone();
        let paste_id = paste_data.id;
        let attached_tags: Vec<PasteTag> = tokio::task::spawn_blocking(move || {
            let tag_ids = tag_dao.get_paste_tags(paste_id)?;
            if tag_ids.is_empty() {
                return Ok::<_, crosspaste_storage::Error>(Vec::new());
            }
            let all = tag_dao.get_all_tags()?;
            Ok(all
                .into_iter()
                .filter(|tag| tag_ids.contains(&tag.id))
                .collect())
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

        let mut content = vec![ContentBlock::Text {
            text: self
                .formatter
                .format_text_with_tags(&paste_data, &attached_tags),
        }];
        content.extend(self.formatter.encode_images(&paste_data).await);
        CallToolResult {
            content,
            is_error: None,
        }
    }

    pub(super) async fn get_clipboard_stats(&self) -> CallToolResult {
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

    pub(super) async fn add_to_clipboard(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        let content = primitive_string(arguments, "content");
        let type_str = primitive_string(arguments, "type")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "text".to_owned());

        let Some(content) = content.filter(|s| !s.trim().is_empty()) else {
            return CallToolResult::error(
                "Error: 'content' parameter is required and must not be blank.",
            );
        };

        let max_non_file_bytes = self
            .app_bridge
            .as_ref()
            .and_then(|bridge| bridge.max_non_file_paste_bytes());
        let mut protected_paths = vec![self.path_provider.storage_root().to_path_buf()];
        if let Some(bridge) = self.app_bridge.as_ref() {
            protected_paths.extend(bridge.protected_paths());
        }
        let app_instance_id = self.app_info.app_instance_id.clone();
        let dao = self.paste_dao.clone();
        let type_for_msg = type_str.clone();

        let created = tokio::task::spawn_blocking(move || {
            let paste_data =
                build_paste_data(&app_instance_id, &content, &type_str, &protected_paths)?;
            if !paste_data.is_file_type()
                && let Some(limit) = max_non_file_bytes
                && paste_data.size > limit
            {
                return Err(format!(
                    "Content ({} bytes) exceeds the configured non-file paste limit of {limit} bytes.",
                    paste_data.size
                ));
            }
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

pub(super) fn build_paste_data(
    app_instance_id: &str,
    content: &str,
    item_type: &str,
    protected_paths: &[PathBuf],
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
        "file" => create_file_paste_item(content, PasteType::FILE, "File", protected_paths)?,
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
            create_file_paste_item(content, PasteType::IMAGE, "Image file", protected_paths)?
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
        paste_uuid: PasteData::generate_paste_uuid(),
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
    protected_paths: &[PathBuf],
) -> Result<(PasteItem, PasteType), String> {
    let path = Path::new(file_path);
    if !path.is_absolute() {
        return Err(format!("'{file_path}' is not an absolute path."));
    }
    let Some(parent) = path.parent() else {
        return Err(format!("{not_found_label} not found: '{file_path}'."));
    };
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{not_found_label} not found: '{file_path}'."))?
        .to_owned();
    // Reconstruct `parent.join(&file_name)` to strip any trailing path separator so POSIX
    // `symlink_metadata` (`lstat`) inspects the link itself instead of dereferencing it.
    let inspect_path = parent.join(&file_name);

    if protected_paths
        .iter()
        .any(|root| !root.as_os_str().is_empty() && is_inside(&inspect_path, root))
    {
        return Err(format!(
            "Access denied: '{file_path}' is inside a protected CrossPaste application directory."
        ));
    }

    let metadata = match std::fs::symlink_metadata(&inspect_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{not_found_label} not found: '{file_path}'."));
        }
        Err(err) => {
            return Err(format!(
                "Cannot inspect {not_found_label} '{file_path}': {err}"
            ));
        }
    };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Err(format!(
            "Symbolic links are not supported for MCP clipboard items: '{file_path}'."
        ));
    }
    if paste_type == PasteType::IMAGE {
        if file_type.is_dir() {
            return Err(format!("'{file_path}' is a directory, not an image file."));
        }
        if !file_type.is_file() {
            return Err(format!(
                "'{file_path}' is not a regular file and cannot be added as an image."
            ));
        }
    } else if !file_type.is_file() && !file_type.is_dir() {
        return Err(format!(
            "'{file_path}' is not a regular file or directory and cannot be added to clipboard."
        ));
    }
    if file_type.is_dir()
        && protected_paths
            .iter()
            .any(|root| !root.as_os_str().is_empty() && is_inside(root, &inspect_path))
    {
        return Err(format!(
            "Access denied: directory '{file_path}' contains a protected CrossPaste application directory."
        ));
    }
    if file_type.is_file() && metadata.len() == 0 {
        return Err(format!(
            "{not_found_label} '{file_path}' is empty and cannot be added to clipboard."
        ));
    }

    let tree = get_file_info_tree_bounded(&inspect_path, MCP_FILE_TREE_LIMITS)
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
