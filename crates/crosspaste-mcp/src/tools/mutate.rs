//! Mutation tools for clipboard history (`edit_paste_item`, `delete_paste_item`).

use crosspaste_core::html::get_html_text;
use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{
    PasteCoordinate, PasteItem, UrlPasteItem, create, paste_state, properties, reader,
};
use crosspaste_storage::paste::files::clear_rendering_files;
use crosspaste_storage::paste::{
    RawPasteSnapshot, SqlPasteDao, rebuild_raw_collection_for_edit, strip_content_edit_extra_info,
    strip_guide_index_from_item,
};
use serde_json::{Map, Value};

use crate::formatter::McpPasteItemFormatter;
use crate::protocol::CallToolResult;

use super::{McpToolProvider, optional_string, required_positive_i64};

struct EditSuccess {
    type_name: &'static str,
    new_hash: String,
    url_cleanup: Option<(UrlPasteItem, PasteCoordinate)>,
}

enum EditFailure {
    NotFound,
    Loading(String),
    Conflict(String),
    Invalid(String),
    Storage(String),
}

impl McpToolProvider {
    pub(super) async fn edit_paste_item(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        let id = match required_positive_i64(arguments, "id") {
            Ok(id) => id,
            Err(err) => return CallToolResult::error(err),
        };
        let content = match optional_string(arguments, "content") {
            Ok(v) => v,
            Err(err) => return CallToolResult::error(err),
        };
        let title = match optional_string(arguments, "title") {
            Ok(v) => v,
            Err(err) => return CallToolResult::error(err),
        };
        let expected_hash = match optional_string(arguments, "expected_hash") {
            Ok(v) => v,
            Err(err) => return CallToolResult::error(err),
        };

        if content.is_none() && title.is_none() {
            return CallToolResult::error(
                "Error: at least one of 'content' or 'title' must be provided.",
            );
        }
        if let Some(ref c) = content
            && c.trim().is_empty()
        {
            return CallToolResult::error("Error: 'content' must not be blank.");
        }
        let trimmed_title = match title {
            Some(ref t) => {
                let trimmed = t.trim();
                if trimmed.is_empty() {
                    return CallToolResult::error("Error: 'title' must not be blank.");
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let expected_hash = match expected_hash {
            Some(ref h) => {
                let trimmed = h.trim();
                if trimmed.is_empty() {
                    return CallToolResult::error("Error: 'expected_hash' must not be blank.");
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let max_non_file_bytes = self
            .app_bridge
            .as_ref()
            .and_then(|bridge| bridge.max_non_file_paste_bytes());
        if let (Some(c), Some(limit)) = (&content, max_non_file_bytes)
            && (c.len() as i64) > limit
        {
            return CallToolResult::error(format!(
                "Error: content ({} bytes) exceeds the configured non-file paste limit of {limit} bytes.",
                c.len()
            ));
        }

        let content_edited = content.is_some();
        let dao = self.paste_dao.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            apply_paste_edit(
                &dao,
                id,
                content.as_deref(),
                trimmed_title.as_deref(),
                expected_hash.as_deref(),
            )
        })
        .await;

        match outcome {
            Ok(Ok(success)) => {
                if content_edited && let Some(bridge) = &self.app_bridge {
                    bridge.on_paste_content_edited(id);
                }
                if let Some((old_url, coordinate)) = success.url_cleanup {
                    let old_url_item = PasteItem::Url(old_url);
                    if old_url_item.marketing_path().is_none() {
                        let path_provider = self.path_provider.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            clear_rendering_files(&old_url_item, &coordinate, &path_provider)
                        })
                        .await;
                    }
                    if let Some(bridge) = &self.app_bridge {
                        bridge.on_url_paste_edited(id);
                    }
                }
                CallToolResult::text(format!(
                    "Successfully updated paste item #{id} (type: {}, hash: {}).",
                    success.type_name, success.new_hash
                ))
            }
            Ok(Err(EditFailure::NotFound)) => {
                CallToolResult::error(format!("No paste item found with ID: {id}"))
            }
            Ok(Err(EditFailure::Loading(msg))) => CallToolResult::error(msg),
            Ok(Err(EditFailure::Conflict(msg)))
            | Ok(Err(EditFailure::Invalid(msg)))
            | Ok(Err(EditFailure::Storage(msg))) => CallToolResult::error(format!("Error: {msg}")),
            Err(e) => CallToolResult::error(format!("Error: {e}")),
        }
    }

    pub(super) async fn delete_paste_item(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        let id = match required_positive_i64(arguments, "id") {
            Ok(id) => id,
            Err(err) => return CallToolResult::error(err),
        };

        let dao = self.paste_dao.clone();
        let deleted = tokio::task::spawn_blocking(move || {
            let paste_before = dao.get_no_delete_paste_data(id)?;
            let marked = dao.mark_delete_active_paste_data(id)?;
            Ok::<_, crosspaste_storage::Error>((marked, paste_before))
        })
        .await;

        match deleted {
            Ok(Ok((true, paste_before))) => {
                if let Some(bridge) = &self.app_bridge {
                    if let Some(paste) = paste_before.as_ref() {
                        bridge.on_paste_deleted_data(paste);
                    }
                    bridge.on_paste_deleted();
                }
                CallToolResult::text(format!("Successfully deleted paste item #{id}."))
            }
            Ok(Ok((false, _))) => {
                CallToolResult::error(format!("No paste item found with ID: {id}"))
            }
            Ok(Err(e)) => CallToolResult::error(format!("Error: {e}")),
            Err(e) => CallToolResult::error(format!("Error: {e}")),
        }
    }
}

fn apply_paste_edit(
    dao: &SqlPasteDao,
    id: i64,
    new_content: Option<&str>,
    new_title: Option<&str>,
    expected_hash: Option<&str>,
) -> Result<EditSuccess, EditFailure> {
    let snapshot = dao
        .get_no_delete_paste_snapshot(id)
        .map_err(|e| EditFailure::Storage(e.to_string()))?
        .ok_or(EditFailure::NotFound)?;

    if snapshot.paste.paste_state != paste_state::LOADED {
        return Err(EditFailure::Loading(
            McpPasteItemFormatter::loading_message(&snapshot.paste),
        ));
    }

    if let Some(expected) = expected_hash
        && snapshot.paste.hash != expected
    {
        return Err(EditFailure::Conflict(format!(
            "paste item #{id} changed while being edited (hash mismatch); fetch it again and retry."
        )));
    }

    let Some(main_item) = snapshot.paste.paste_appear_item.as_ref() else {
        return Err(EditFailure::Invalid(format!(
            "paste item #{id} has no editable content."
        )));
    };
    let type_name = snapshot.paste.paste_type().name;

    if let Some(content) = new_content {
        edit_with_content(dao, &snapshot, main_item, type_name, content, new_title)
    } else if let Some(title) = new_title {
        edit_title_only(dao, &snapshot, main_item, type_name, title)
    } else {
        Err(EditFailure::Invalid(
            "at least one of 'content' or 'title' must be provided.".to_owned(),
        ))
    }
}

fn edit_with_content(
    dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    type_name: &'static str,
    new_content: &str,
    new_title: Option<&str>,
) -> Result<EditSuccess, EditFailure> {
    let id = snapshot.paste.id;
    let old_url_item = match main_item {
        PasteItem::Url(u) => Some(u.clone()),
        _ => None,
    };

    let (mut new_main_item, url_changed) = match main_item {
        PasteItem::Text(item) => (
            PasteItem::Text(create::text(
                item.identifiers.clone(),
                new_content.to_owned(),
                strip_content_edit_extra_info(item.extra_info.as_ref()),
            )),
            false,
        ),
        PasteItem::Html(item) => {
            let extracted = get_html_text(new_content);
            if extracted.as_deref().is_none_or(|s| s.trim().is_empty()) {
                return Err(EditFailure::Invalid(
                    "Invalid HTML content: cannot extract text from the provided HTML.".to_owned(),
                ));
            }
            (
                PasteItem::Html(create::html(
                    item.identifiers.clone(),
                    new_content.to_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                false,
            )
        }
        PasteItem::Rtf(item) => {
            if !new_content.trim_start().starts_with("{\\rtf") {
                return Err(EditFailure::Invalid(
                    "Invalid RTF content: must start with '{\\rtf'.".to_owned(),
                ));
            }
            (
                PasteItem::Rtf(create::rtf(
                    item.identifiers.clone(),
                    new_content.to_owned(),
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                false,
            )
        }
        PasteItem::Url(item) => {
            if !is_valid_url(new_content) {
                return Err(EditFailure::Invalid(format!(
                    "'{new_content}' is not a valid URL."
                )));
            }
            let changed = item.url != new_content;
            (rebuild_url_item(item, new_content), changed)
        }
        PasteItem::Color(item) => {
            let Some(argb) = to_color(new_content) else {
                return Err(EditFailure::Invalid(format!(
                    "Invalid color value: '{new_content}'. Supported formats: #RGB, #RRGGBB, #RRGGBBAA, rgb(), rgba(), hsl(), hsla(), CSS color names."
                )));
            };
            (
                PasteItem::Color(create::color(
                    item.identifiers.clone(),
                    argb,
                    strip_content_edit_extra_info(item.extra_info.as_ref()),
                )),
                false,
            )
        }
        PasteItem::Files(_) | PasteItem::Images(_) => {
            return Err(EditFailure::Invalid(format!(
                "paste item #{id} ({type_name}) cannot have its content edited as text."
            )));
        }
    };

    if let Some(title) = new_title {
        new_main_item.set_user_edit_name(title.to_owned());
    }
    if !new_main_item.is_valid() {
        return Err(EditFailure::Invalid(format!(
            "Invalid {type_name} content: updated item cannot be stored."
        )));
    }

    let derived_text = reader::get_text(&new_main_item);
    let Some((new_collection_json, companions_size_delta)) =
        rebuild_raw_collection_for_edit(&snapshot.raw_collection, &derived_text)
    else {
        return Err(EditFailure::Conflict(format!(
            "paste item #{id} has corrupted companion data and cannot be safely edited."
        )));
    };

    let search_content = build_search_content(snapshot.paste.source.as_deref(), &new_main_item);
    let added_size = (new_main_item.size() - main_item.size()) + companions_size_delta;
    let new_hash = new_main_item.hash().to_owned();

    let applied = dao
        .update_paste_content_raw_json(
            snapshot,
            &new_main_item,
            &new_collection_json,
            &search_content,
            added_size,
            &snapshot.paste.hash,
        )
        .map_err(|e| EditFailure::Storage(e.to_string()))?;

    if !applied {
        return Err(EditFailure::Conflict(format!(
            "paste item #{id} changed while being edited; fetch it again and retry."
        )));
    }

    let url_cleanup = if url_changed {
        old_url_item.map(|old_url| (old_url, snapshot.paste.paste_coordinate()))
    } else {
        None
    };

    Ok(EditSuccess {
        type_name,
        new_hash,
        url_cleanup,
    })
}

fn edit_title_only(
    dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    main_item: &PasteItem,
    type_name: &'static str,
    new_title: &str,
) -> Result<EditSuccess, EditFailure> {
    let id = snapshot.paste.id;
    let mut updated_item = main_item.clone();
    updated_item.set_user_edit_name(new_title.to_owned());
    strip_guide_index_from_item(&mut updated_item);

    let search_content = build_search_content(snapshot.paste.source.as_deref(), &updated_item);
    let new_hash = updated_item.hash().to_owned();

    let applied = dao
        .update_paste_appear_item_if_unchanged_raw(snapshot, &updated_item, &search_content, 0)
        .map_err(|e| EditFailure::Storage(e.to_string()))?;

    if !applied {
        return Err(EditFailure::Conflict(format!(
            "paste item #{id} changed while being edited; fetch it again and retry."
        )));
    }

    Ok(EditSuccess {
        type_name,
        new_hash,
        url_cleanup: None,
    })
}

fn rebuild_url_item(url_item: &UrlPasteItem, new_url: &str) -> PasteItem {
    let base_extra = strip_content_edit_extra_info(url_item.extra_info.as_ref());
    let extra_info = base_extra.and_then(|info| {
        if new_url == url_item.url {
            Some(info)
        } else {
            let filtered: serde_json::Map<String, Value> = info
                .into_iter()
                .filter(|(k, _)| {
                    k.as_str() != properties::TITLE && k.as_str() != properties::MARKETING_PATH
                })
                .collect();
            (!filtered.is_empty()).then_some(filtered)
        }
    });
    PasteItem::Url(create::url(
        url_item.identifiers.clone(),
        new_url,
        extra_info,
    ))
}

fn build_search_content(source: Option<&str>, item: &PasteItem) -> String {
    let mut search_parts: Vec<String> = Vec::new();
    if let PasteItem::Url(url_item) = item
        && let Some(title) = url_item.title()
        && !title.is_empty()
    {
        search_parts.push(title.to_owned());
    }
    if let Some(title) = item.user_edit_name() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            search_parts.push(trimmed.to_owned());
        }
    }
    if let Some(body) = reader::get_search_content(item) {
        search_parts.push(body);
    }
    let search_refs: Vec<&str> = search_parts.iter().map(String::as_str).collect();
    create_search_content(source, search_refs)
}
