//! MCP resources provider (1:1 port of Kotlin `McpResourceProvider.kt`):
//! - `clipboard://latest` (`text/plain`)
//! - `clipboard://stats` (`application/json`)

use std::sync::Arc;

use crosspaste_storage::paste::SqlPasteDao;

use super::formatter::McpPasteItemFormatter;
use super::protocol::{ReadResourceResult, ResourceDescriptor, TextResourceContents};

pub struct McpResourceProvider {
    paste_dao: Arc<SqlPasteDao>,
    formatter: Arc<McpPasteItemFormatter>,
}

impl McpResourceProvider {
    pub fn new(paste_dao: Arc<SqlPasteDao>, formatter: Arc<McpPasteItemFormatter>) -> Self {
        Self {
            paste_dao,
            formatter,
        }
    }

    pub fn list_resources(&self) -> Vec<ResourceDescriptor> {
        vec![
            ResourceDescriptor {
                uri: "clipboard://latest".to_owned(),
                name: "Latest Clipboard".to_owned(),
                description: Some("The most recent clipboard item content".to_owned()),
                mime_type: Some("text/plain".to_owned()),
            },
            ResourceDescriptor {
                uri: "clipboard://stats".to_owned(),
                name: "Clipboard Statistics".to_owned(),
                description: Some("Overview of clipboard history statistics".to_owned()),
                mime_type: Some("application/json".to_owned()),
            },
        ]
    }

    pub async fn read_resource(&self, uri: &str) -> Result<ReadResourceResult, String> {
        match uri {
            "clipboard://latest" => {
                let latest = self
                    .formatter
                    .latest_paste_data()
                    .await
                    .map_err(|e| format!("Failed to read latest clipboard item: {e}"))?;
                let text = match latest {
                    None => "No clipboard items available.".to_owned(),
                    Some(ref data) if McpPasteItemFormatter::is_loading(data) => {
                        McpPasteItemFormatter::loading_message(data)
                    }
                    Some(ref data) => self.formatter.format_text(data),
                };
                Ok(ReadResourceResult {
                    contents: vec![TextResourceContents {
                        uri: uri.to_owned(),
                        mime_type: Some("text/plain".to_owned()),
                        text,
                    }],
                })
            }
            "clipboard://stats" => {
                let dao = self.paste_dao.clone();
                let stats = tokio::task::spawn_blocking(move || dao.get_paste_resource_info(None))
                    .await
                    .map_err(|e| format!("Failed to read clipboard stats: {e}"))?
                    .map_err(|e| format!("Failed to read clipboard stats: {e}"))?;
                let json = format!(
                    "{{\n\
                     \x20 \"totalCount\": {},\n\
                     \x20 \"totalSize\": {},\n\
                     \x20 \"types\": {{\n\
                     \x20   \"text\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"url\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"html\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"rtf\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"image\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"file\": {{ \"count\": {}, \"size\": {} }},\n\
                     \x20   \"color\": {{ \"count\": {}, \"size\": {} }}\n\
                     \x20 }}\n\
                     }}",
                    stats.paste_count,
                    stats.paste_size,
                    stats.text_count,
                    stats.text_size,
                    stats.url_count,
                    stats.url_size,
                    stats.html_count,
                    stats.html_size,
                    stats.rtf_count,
                    stats.rtf_size,
                    stats.image_count,
                    stats.image_size,
                    stats.file_count,
                    stats.file_size,
                    stats.color_count,
                    stats.color_size,
                );
                Ok(ReadResourceResult {
                    contents: vec![TextResourceContents {
                        uri: uri.to_owned(),
                        mime_type: Some("application/json".to_owned()),
                        text: json,
                    }],
                })
            }
            other => Err(format!("Resource not found: {other}")),
        }
    }
}
