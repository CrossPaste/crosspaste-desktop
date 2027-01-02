//! Mutation tools for clipboard history (`edit_paste_item`, `delete_paste_item`).

use std::borrow::Cow;

use crosspaste_storage::paste::{
    EditConflictReason, EditPrecondition, PasteContentPatch, PasteEditRequest, UnifiedEditOutcome,
    apply_paste_edit,
};
use serde_json::{Map, Value};

use crate::formatter::McpPasteItemFormatter;
use crate::protocol::CallToolResult;

use super::{McpToolProvider, optional_string, required_positive_i64};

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
        let bridge = self.app_bridge.clone();
        let dao = self.paste_dao.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let request = PasteEditRequest {
                content: content
                    .as_deref()
                    .map(|text| PasteContentPatch::Auto(Cow::Borrowed(text))),
                title: trimmed_title.as_deref(),
                precondition: match expected_hash.as_deref() {
                    Some(hash) => EditPrecondition::Hash(hash),
                    None => EditPrecondition::None,
                },
            };
            if let Some(ref bridge) = bridge
                && let Some(result) = bridge.edit_paste(id, &request)
            {
                return result;
            }
            let outcome = apply_paste_edit(&dao, id, request).map_err(|e| e.to_string())?;
            if let UnifiedEditOutcome::Updated(ref applied) = outcome
                && let Some(ref bridge) = bridge
            {
                if content_edited {
                    bridge.on_paste_content_edited(id);
                }
                if applied.url_changed {
                    bridge.on_url_paste_edited(id);
                }
            }
            Ok(outcome)
        })
        .await;

        match outcome {
            Ok(Ok(UnifiedEditOutcome::Updated(applied))) => CallToolResult::text(format!(
                "Successfully updated paste item #{id} (type: {}, hash: {}).",
                applied.type_name, applied.new_hash
            )),
            Ok(Ok(UnifiedEditOutcome::NotFound)) => {
                CallToolResult::error(format!("No paste item found with ID: {id}"))
            }
            Ok(Ok(UnifiedEditOutcome::Loading(paste))) => {
                CallToolResult::error(McpPasteItemFormatter::loading_message(&paste))
            }
            Ok(Ok(UnifiedEditOutcome::Conflict(EditConflictReason::PreconditionMismatch))) => {
                CallToolResult::error(format!(
                    "Error: paste item #{id} changed while being edited (hash mismatch); fetch it again and retry."
                ))
            }
            Ok(Ok(UnifiedEditOutcome::Conflict(EditConflictReason::ConcurrentModification))) => {
                CallToolResult::error(format!(
                    "Error: paste item #{id} changed while being edited; fetch it again and retry."
                ))
            }
            Ok(Ok(UnifiedEditOutcome::Conflict(EditConflictReason::CorruptCollection))) => {
                CallToolResult::error(format!(
                    "Error: paste item #{id} has corrupted companion data and cannot be safely edited."
                ))
            }
            Ok(Ok(UnifiedEditOutcome::NotEditable { type_name })) => {
                CallToolResult::error(format!(
                    "Error: paste item #{id} ({type_name}) cannot have its content edited as text."
                ))
            }
            Ok(Ok(UnifiedEditOutcome::InvalidContent { reason })) => {
                CallToolResult::error(format!("Error: {reason}"))
            }
            Ok(Err(msg)) => CallToolResult::error(format!("Error: {msg}")),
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

        let bridge = self.app_bridge.clone();
        let dao = self.paste_dao.clone();
        let deleted = tokio::task::spawn_blocking(move || {
            if let Some(ref bridge) = bridge
                && let Some(result) = bridge.delete_paste(id)
            {
                return result;
            }
            let paste_before = if bridge.is_some() {
                dao.get_no_delete_paste_data(id)
                    .map_err(|e| e.to_string())?
            } else {
                None
            };
            let deleted = dao
                .mark_delete_active_paste_data(id)
                .map_err(|e| e.to_string())?;
            if deleted && let Some(ref bridge) = bridge {
                if let Some(paste) = paste_before.as_ref() {
                    bridge.on_paste_deleted_data(paste);
                }
                bridge.on_paste_deleted();
            }
            Ok(deleted)
        })
        .await;

        match deleted {
            Ok(Ok(true)) => CallToolResult::text(format!("Successfully deleted paste item #{id}.")),
            Ok(Ok(false)) => CallToolResult::error(format!("No paste item found with ID: {id}")),
            Ok(Err(e)) => CallToolResult::error(format!("Error: {e}")),
            Err(e) => CallToolResult::error(format!("Error: {e}")),
        }
    }
}
