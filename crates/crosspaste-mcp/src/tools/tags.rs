//! Tag listing and paste-tag association tools (`list_tags`, `add_tag_to_paste`,
//! `remove_tag_from_paste`).

use crosspaste_core::paste::PasteTag;
use crosspaste_storage::paste::{SqlPasteTagDao, TagLinkOutcome};
use serde_json::{Map, Value};

use crate::protocol::CallToolResult;

use super::{McpToolProvider, optional_positive_i64, optional_string, required_positive_i64};

#[derive(Clone, Copy)]
enum TagLinkAction {
    Bind,
    Unbind,
}

impl McpToolProvider {
    pub(super) async fn list_tags(&self) -> CallToolResult {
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

    pub(super) async fn add_tag_to_paste(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        self.update_paste_tag_link(arguments, TagLinkAction::Bind)
            .await
    }

    pub(super) async fn remove_tag_from_paste(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        self.update_paste_tag_link(arguments, TagLinkAction::Unbind)
            .await
    }

    async fn update_paste_tag_link(
        &self,
        arguments: Option<&Map<String, Value>>,
        action: TagLinkAction,
    ) -> CallToolResult {
        let paste_id = match required_positive_i64(arguments, "paste_id") {
            Ok(id) => id,
            Err(err) => return CallToolResult::error(err),
        };
        let tag_id = match optional_positive_i64(arguments, "tag_id") {
            Ok(v) => v,
            Err(err) => return CallToolResult::error(err),
        };
        let tag_name = match optional_string(arguments, "tag") {
            Ok(Some(s)) if s.trim().is_empty() => {
                return CallToolResult::error("Error: 'tag' must not be blank.");
            }
            Ok(v) => v,
            Err(err) => return CallToolResult::error(err),
        };

        if tag_id.is_none() && tag_name.is_none() {
            return CallToolResult::error(
                "Error: at least one of 'tag_id' or 'tag' must be provided. Use list_tags to see available tags.",
            );
        }

        let bridge = self.app_bridge.clone();
        let tag_dao = self.paste_tag_dao.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let tag = resolve_tag(&tag_dao, tag_id, tag_name.as_deref())?;
            let link_result = match action {
                TagLinkAction::Bind => {
                    if let Some(result) = bridge
                        .as_ref()
                        .and_then(|b| b.bind_paste_tag(paste_id, tag.id))
                    {
                        result.map_err(|e| format!("Error: {e}"))?
                    } else {
                        tag_dao
                            .bind_paste_tag_checked(paste_id, tag.id)
                            .map_err(|e| format!("Error: {e}"))?
                    }
                }
                TagLinkAction::Unbind => {
                    if let Some(result) = bridge
                        .as_ref()
                        .and_then(|b| b.unbind_paste_tag(paste_id, tag.id))
                    {
                        result.map_err(|e| format!("Error: {e}"))?
                    } else {
                        tag_dao
                            .unbind_paste_tag_checked(paste_id, tag.id)
                            .map_err(|e| format!("Error: {e}"))?
                    }
                }
            };
            Ok::<(PasteTag, TagLinkOutcome), String>((tag, link_result))
        })
        .await;

        match outcome {
            Ok(Ok((tag, TagLinkOutcome::Changed))) => match action {
                TagLinkAction::Bind => CallToolResult::text(format!(
                    "Successfully added tag '[{}] {}' to paste item #{paste_id}.",
                    tag.id, tag.name
                )),
                TagLinkAction::Unbind => CallToolResult::text(format!(
                    "Successfully removed tag '[{}] {}' from paste item #{paste_id}.",
                    tag.id, tag.name
                )),
            },
            Ok(Ok((tag, TagLinkOutcome::AlreadyInState))) => match action {
                TagLinkAction::Bind => CallToolResult::text(format!(
                    "Tag '[{}] {}' is already attached to paste item #{paste_id}.",
                    tag.id, tag.name
                )),
                TagLinkAction::Unbind => CallToolResult::text(format!(
                    "Tag '[{}] {}' is not attached to paste item #{paste_id}.",
                    tag.id, tag.name
                )),
            },
            Ok(Ok((_, TagLinkOutcome::PasteNotFound))) => {
                CallToolResult::error(format!("No paste item found with ID: {paste_id}"))
            }
            Ok(Ok((tag, TagLinkOutcome::TagNotFound))) => CallToolResult::error(format!(
                "Error: no tag found with ID: {}. Use list_tags to see available tags.",
                tag.id
            )),
            Ok(Err(msg)) => CallToolResult::error(msg),
            Err(e) => CallToolResult::error(format!("Error: {e}")),
        }
    }
}

fn resolve_tag(
    tag_dao: &SqlPasteTagDao,
    tag_id: Option<i64>,
    tag_name: Option<&str>,
) -> Result<PasteTag, String> {
    if let Some(id) = tag_id {
        let Some(tag) = tag_dao.get_tag(id).map_err(|e| format!("Error: {e}"))? else {
            return Err(format!(
                "Error: no tag found with ID: {id}. Use list_tags to see available tags."
            ));
        };
        if let Some(expected_name) = tag_name
            && tag.name != expected_name
        {
            return Err(format!(
                "Error: tag_id {id} ('{}') does not match tag name '{expected_name}'.",
                tag.name
            ));
        }
        return Ok(tag);
    }

    let name = tag_name.expect("tag_id or tag_name checked by caller");
    let matches: Vec<PasteTag> = tag_dao
        .get_all_tags()
        .map_err(|e| format!("Error: {e}"))?
        .into_iter()
        .filter(|t| t.name == name)
        .collect();
    match matches.as_slice() {
        [] => Err(format!(
            "Error: no tag named '{name}'. Use list_tags to see available tags."
        )),
        [only] => Ok(only.clone()),
        _ => Err(format!(
            "Error: multiple tags are named '{name}'; specify 'tag_id' from list_tags instead."
        )),
    }
}
