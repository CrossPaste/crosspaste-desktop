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

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{
        PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_platform::image::system_image_writer;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::{DB_NAME, Database};

    use super::*;

    #[tokio::test]
    async fn read_resource_handles_empty_loading_loaded_stats_and_unknown_uri() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
        let app_info = AppInfo {
            app_instance_id: "res-test".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let path_provider = Arc::new(UserDataPathProvider::new(data_dir));
        let dao = Arc::new(SqlPasteDao::new(app_info, db, path_provider.clone()));
        let formatter = Arc::new(McpPasteItemFormatter::new(
            dao.clone(),
            path_provider,
            system_image_writer(),
        ));
        let provider = McpResourceProvider::new(dao.clone(), formatter);

        let empty = provider.read_resource("clipboard://latest").await.unwrap();
        assert_eq!(empty.contents[0].text, "No clipboard items available.");

        let item = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "latest text".into(),
            None,
        ));
        let id = dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "res-test".into(),
                    paste_type: PasteType::TEXT.code,
                    size: item.size(),
                    hash: item.hash().to_owned(),
                    paste_appear_item: Some(item),
                    paste_collection: PasteCollection::default(),
                    create_time: 100,
                    paste_state: paste_state::LOADING,
                    ..PasteData::default()
                },
                Some(paste_state::LOADING),
            )
            .unwrap();
        let loading = provider.read_resource("clipboard://latest").await.unwrap();
        assert!(loading.contents[0].text.contains("still being saved"));

        dao.update_paste_state(id, paste_state::LOADED).unwrap();
        let loaded = provider.read_resource("clipboard://latest").await.unwrap();
        assert!(loaded.contents[0].text.contains("latest text"));

        let stats = provider.read_resource("clipboard://stats").await.unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&stats.contents[0].text).unwrap();
        assert_eq!(parsed["totalCount"], 1);
        assert_eq!(parsed["types"]["text"]["count"], 1);

        assert!(provider.read_resource("clipboard://nope").await.is_err());
    }
}
