//! Renders one clipboard item for MCP clients, shared by the `get_paste_item` tool and the
//! `clipboard://latest` resource so both report the same content (1:1 port of Kotlin
//! `McpPasteItemFormatter.kt` + `McpImageEncoder.kt`).

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crosspaste_core::paste::reader::{get_summary, to_hex_string};
use crosspaste_core::paste::{
    ColorPasteItem, PasteData, PasteItem, PasteTag, PasteType, paste_state,
};
use crosspaste_platform::image::ImageWriter;
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::paste::{PasteSearch, SqlPasteDao};
use crosspaste_storage::path::UserDataPathProvider;

use super::protocol::ContentBlock;

/// Maximum number of images returned inline for a single image paste item (Kotlin `MAX_IMAGES`).
pub const MAX_IMAGES: usize = 3;
/// Maximum longest edge in pixels for MCP inline images (Kotlin `McpImageEncoder.MAX_EDGE`).
pub const MAX_EDGE: u32 = 1568;
/// Decompression-bomb guard: refuse images with more than 64M pixels (Kotlin `MAX_SOURCE_PIXELS`).
pub const MAX_SOURCE_PIXELS: u64 = 64_000_000;
/// JPEG quality for opaque inline images (Kotlin `McpImageEncoder.JPEG_QUALITY`).
pub const JPEG_QUALITY: f32 = 0.85;

pub struct McpPasteItemFormatter {
    paste_dao: Arc<SqlPasteDao>,
    path_provider: Arc<UserDataPathProvider>,
    image_writer: Arc<dyn ImageWriter>,
}

impl McpPasteItemFormatter {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        path_provider: Arc<UserDataPathProvider>,
        image_writer: Arc<dyn ImageWriter>,
    ) -> Self {
        Self {
            paste_dao,
            path_provider,
            image_writer,
        }
    }

    /// The newest non-deleted item, which may still be [`Self::is_loading`].
    pub async fn latest_paste_data(&self) -> Result<Option<PasteData>, String> {
        let dao = self.paste_dao.clone();
        tokio::task::spawn_blocking(move || {
            let search = PasteSearch::new(Vec::new(), 1);
            let mut items = dao.search_paste_data(&search).map_err(|e| e.to_string())?;
            Ok(items.drain(..).next())
        })
        .await
        .map_err(|e| format!("latest_paste_data worker failed: {e}"))?
    }

    pub fn is_loading(paste_data: &PasteData) -> bool {
        paste_data.paste_state == paste_state::LOADING
    }

    pub fn loading_message(paste_data: &PasteData) -> String {
        format!(
            "Clipboard item #{} is still being saved; retry in a moment.",
            paste_data.id
        )
    }

    pub fn format_text(&self, paste_data: &PasteData) -> String {
        self.format_text_with_tags(paste_data, &[])
    }

    pub fn format_text_with_tags(&self, paste_data: &PasteData, tags: &[PasteTag]) -> String {
        let mut out = String::new();
        out.push_str(&format!("Paste Item #{}\n", paste_data.id));
        out.push_str(&format!("Type: {}\n", paste_data.paste_type().name));
        out.push_str(&format!(
            "Source: {}\n",
            paste_data.source.as_deref().unwrap_or("unknown")
        ));
        out.push_str(&format!("Favorite: {}\n", paste_data.favorite));
        out.push_str(&format!("Size: {} bytes\n", paste_data.size));
        out.push_str(&format!("Created: {}\n", paste_data.create_time));
        out.push_str(&format!("Remote: {}\n", paste_data.remote));
        if !paste_data.hash.is_empty() {
            out.push_str(&format!("Hash: {}\n", paste_data.hash));
        }
        if let Some(title) = paste_data
            .paste_appear_item
            .as_ref()
            .and_then(PasteItem::user_edit_name)
            && !title.is_empty()
        {
            out.push_str(&format!("Title: {title}\n"));
        }
        if !tags.is_empty() {
            let formatted = tags
                .iter()
                .map(|tag| format!("[{}] {}", tag.id, tag.name))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("Tags: {formatted}\n"));
        }
        out.push('\n');
        out.push_str("--- Content ---\n");
        self.append_content(&mut out, paste_data);
        out
    }

    /// Formats a one-line summary matching Kotlin `PasteDataHelper.getSummary(item, "Loading...", "Unknown")`.
    pub fn format_summary(paste_data: &PasteData) -> String {
        if Self::is_loading(paste_data) {
            return "Loading...".to_owned();
        }
        match &paste_data.paste_appear_item {
            Some(item) => {
                if let Some(name) = item.user_edit_name()
                    && !name.is_empty()
                {
                    return name;
                }
                let summary = get_summary(item);
                if summary.is_empty() {
                    "Unknown".to_owned()
                } else {
                    summary
                }
            }
            None => "Unknown".to_owned(),
        }
    }

    /// Encodes the first [`MAX_IMAGES`] files of an image paste item as MCP `ImageContent` blocks,
    /// skipping any file that cannot be decoded or exceeds [`MAX_SOURCE_PIXELS`].
    pub async fn encode_images(&self, paste_data: &PasteData) -> Vec<ContentBlock> {
        if paste_data.paste_type() != PasteType::IMAGE {
            return Vec::new();
        }
        let Some(item) = paste_data
            .appear_items()
            .find(|it| matches!(it, PasteItem::Images(_) | PasteItem::Files(_)))
        else {
            return Vec::new();
        };
        let paths: Vec<_> = get_file_paths(item, &self.path_provider)
            .into_iter()
            .take(MAX_IMAGES)
            .collect();
        if paths.is_empty() {
            return Vec::new();
        }
        let writer = self.image_writer.clone();
        tokio::task::spawn_blocking(move || {
            paths
                .into_iter()
                .filter_map(|path| encode_image_file(writer.as_ref(), &path))
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    fn append_content(&self, out: &mut String, paste_data: &PasteData) {
        match paste_data.paste_type() {
            PasteType::TEXT => {
                let text = paste_data.appear_items().find_map(|item| match item {
                    PasteItem::Text(t) => Some(t.text.as_str()),
                    _ => None,
                });
                out.push_str(text.unwrap_or("(empty)"));
                out.push('\n');
            }
            PasteType::URL => {
                let url_item = paste_data.appear_items().find_map(|item| match item {
                    PasteItem::Url(u) => Some(u),
                    _ => None,
                });
                out.push_str(&format!(
                    "URL: {}\n",
                    url_item.map(|u| u.url.as_str()).unwrap_or("(empty)")
                ));
                if let Some(title) = url_item.and_then(|u| u.title()) {
                    out.push_str(&format!("Title: {title}\n"));
                }
            }
            PasteType::COLOR => {
                if let Some(color) = paste_data.appear_items().find_map(|item| match item {
                    PasteItem::Color(c) => Some(c),
                    _ => None,
                }) {
                    out.push_str(&format!("Hex: {}\n", to_hex_string(color)));
                    out.push_str(&format!("RGBA: {}\n", to_rgba_string(color)));
                }
            }
            PasteType::FILE | PasteType::IMAGE => {
                let file_item = paste_data
                    .appear_items()
                    .find(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)));
                match file_item {
                    None => out.push_str("(no files)\n"),
                    Some(item @ (PasteItem::Files(files) | PasteItem::Images(files))) => {
                        out.push_str(&format!("Files ({}):\n", files.count));
                        for path in get_file_paths(item, &self.path_provider) {
                            out.push_str(&format!("  - {}\n", path.display()));
                        }
                    }
                    Some(_) => unreachable!(),
                }
            }
            PasteType::HTML | PasteType::RTF => {
                let text = paste_data.appear_items().find_map(|item| match item {
                    PasteItem::Text(t) => Some(t.text.as_str()),
                    _ => None,
                });
                if let Some(text) = text {
                    out.push_str(text);
                    out.push('\n');
                } else {
                    let summary = paste_data
                        .paste_appear_item
                        .as_ref()
                        .map(get_summary)
                        .filter(|s| !s.is_empty());
                    out.push_str(summary.as_deref().unwrap_or("(no text representation)"));
                    out.push('\n');
                }
            }
            _ => {
                let summary = paste_data
                    .paste_appear_item
                    .as_ref()
                    .map(get_summary)
                    .filter(|s| !s.is_empty());
                out.push_str(summary.as_deref().unwrap_or("(unknown content)"));
                out.push('\n');
            }
        }
    }
}

fn encode_image_file(writer: &dyn ImageWriter, path: &Path) -> Option<ContentBlock> {
    let (bytes, mime_type) =
        writer.encode_mcp_image(path, MAX_EDGE, MAX_SOURCE_PIXELS, JPEG_QUALITY)?;
    Some(ContentBlock::Image {
        data: STANDARD.encode(bytes),
        mime_type: mime_type.to_owned(),
    })
}

/// Kotlin `PasteColor.toRGBAString()`: `"rgba(r, g, b, a)"` where `a` is `alpha / 255f`
/// formatted like Java/Kotlin `Float.toString()` (e.g. `1.0`, `0.0`, `0.5019608`).
pub fn to_rgba_string(item: &ColorPasteItem) -> String {
    let [alpha, red, green, blue] = item.color.to_be_bytes();
    let alpha_f = f32::from(alpha) / 255.0_f32;
    let alpha_str = if alpha_f.fract() == 0.0 {
        format!("{alpha_f:.1}")
    } else {
        format!("{alpha_f}")
    };
    format!("rgba({red}, {green}, {blue}, {alpha_str})")
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{ExtraInfo, PasteCollection, create, properties};
    use crosspaste_platform::image::system_image_writer;
    use crosspaste_storage::{DB_NAME, Database};
    use serde_json::json;

    use super::*;

    fn test_formatter() -> (tempfile::TempDir, McpPasteItemFormatter) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
        let app_info = AppInfo {
            app_instance_id: "fmt-test".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let path_provider = Arc::new(UserDataPathProvider::new(data_dir));
        let paste_dao = Arc::new(SqlPasteDao::new(app_info, db, path_provider.clone()));
        (
            dir,
            McpPasteItemFormatter::new(paste_dao, path_provider, system_image_writer()),
        )
    }

    #[test]
    fn to_rgba_string_formats_opaque_transparent_and_fractional_alpha() {
        let opaque = create::color(Vec::new(), 0xFFFF_8000_u32 as i32, None);
        assert_eq!(to_rgba_string(&opaque), "rgba(255, 128, 0, 1.0)");

        let transparent = create::color(Vec::new(), 0x0010_2030, None);
        assert_eq!(to_rgba_string(&transparent), "rgba(16, 32, 48, 0.0)");

        let half = create::color(Vec::new(), 0x8000_FF00_u32 as i32, None);
        assert!(to_rgba_string(&half).starts_with("rgba(0, 255, 0, 0.50"));
    }

    #[test]
    fn format_summary_and_text_cover_loading_title_url_and_tags() {
        let (_dir, formatter) = test_formatter();

        let loading = PasteData {
            id: 5,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        assert_eq!(
            McpPasteItemFormatter::format_summary(&loading),
            "Loading..."
        );
        assert!(McpPasteItemFormatter::loading_message(&loading).contains("#5"));

        let mut extra = ExtraInfo::new();
        extra.insert(properties::TITLE.to_owned(), json!("Example Site"));
        extra.insert(properties::NAME.to_owned(), json!("Docs Link"));
        let url_item = PasteItem::Url(create::url(
            vec!["application/x-java-url".into()],
            "https://example.com/docs",
            Some(extra),
        ));
        let paste = PasteData {
            id: 9,
            paste_type: PasteType::URL.code,
            size: url_item.size(),
            hash: url_item.hash().to_owned(),
            paste_appear_item: Some(url_item),
            paste_collection: PasteCollection::default(),
            source: Some("Browser".into()),
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        assert_eq!(McpPasteItemFormatter::format_summary(&paste), "Docs Link");

        let tags = vec![PasteTag {
            id: 3,
            name: "Pinned".into(),
            color: 0,
            sort_order: 1,
        }];
        let rendered = formatter.format_text_with_tags(&paste, &tags);
        assert!(rendered.contains("Paste Item #9"));
        assert!(rendered.contains("Title: Docs Link"));
        assert!(rendered.contains("Tags: [3] Pinned"));
        assert!(rendered.contains("URL: https://example.com/docs"));
        assert!(rendered.contains("Title: Example Site"));
    }
}
