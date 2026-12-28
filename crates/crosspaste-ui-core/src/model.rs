use crosspaste_app::SyncStartupState;
use crosspaste_app::paste::paste_service::{PasteAssetResolver, PastePageCursor, PastePageQuery};
use crosspaste_core::paste::{
    PasteCoordinate, PasteData, PasteItem, PasteTag, PasteType, paste_state, reader, search_content,
};

use crate::image_size::read_image_size;

/// Default page/window size when a caller passes `limit == 0`.
pub const DEFAULT_HISTORY_LIMIT: u32 = 50;
/// Hard upper bound on a single history snapshot window so UI snapshots stay lightweight.
pub const MAX_HISTORY_LIMIT: u32 = 200;
/// Maximum number of Unicode scalar values included in [`PasteCardViewModel::preview`].
pub const MAX_PREVIEW_CHARS: usize = 240;
/// Maximum number of Unicode scalar values included in card/detail scraped URL titles (`url_title`).
pub const MAX_URL_TITLE_CHARS: usize = 512;
/// Maximum byte length for bounded inline HTML/RTF card previews so history snapshots stay light.
pub const MAX_RICH_PREVIEW_BYTES: usize = 16_384;
/// Kotlin `DesktopAppSize.MIN_SEARCH_WINDOW_HEIGHT`.
pub const MIN_SEARCH_WINDOW_HEIGHT: u32 = 250;
/// Kotlin `DesktopAppSize.MAX_SEARCH_WINDOW_HEIGHT`.
pub const MAX_SEARCH_WINDOW_HEIGHT: u32 = 420;
/// Kotlin `DesktopAppConfig.searchWindowHeight` default.
pub const DEFAULT_SEARCH_WINDOW_HEIGHT: u32 = 332;

/// Sync listener status reported by [`crate::AppHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    Running { port: u16 },
    Unavailable { reason: String },
}

impl From<&SyncStartupState> for SyncStatus {
    fn from(state: &SyncStartupState) -> Self {
        match state {
            SyncStartupState::Running { port } => Self::Running { port: *port },
            SyncStartupState::Unavailable { reason } => Self::Unavailable {
                reason: reason.clone(),
            },
        }
    }
}

/// High-level paste kind exposed to native shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PasteKind {
    Text,
    Html,
    Url,
    Rtf,
    Image,
    File,
    Color,
    Unknown,
}

impl PasteKind {
    pub fn from_paste_type(paste_type: PasteType) -> Self {
        match paste_type {
            PasteType::TEXT => Self::Text,
            PasteType::HTML => Self::Html,
            PasteType::URL => Self::Url,
            PasteType::RTF => Self::Rtf,
            PasteType::IMAGE => Self::Image,
            PasteType::FILE => Self::File,
            PasteType::COLOR => Self::Color,
            _ => Self::Unknown,
        }
    }

    pub fn to_paste_type_code(self) -> Option<i32> {
        match self {
            Self::Text => Some(PasteType::TEXT.code),
            Self::Html => Some(PasteType::HTML.code),
            Self::Url => Some(PasteType::URL.code),
            Self::Rtf => Some(PasteType::RTF.code),
            Self::Image => Some(PasteType::IMAGE.code),
            Self::File => Some(PasteType::FILE.code),
            Self::Color => Some(PasteType::COLOR.code),
            Self::Unknown => None,
        }
    }
}

/// Connected paired device available as a targeted "Sync to" destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedDeviceViewModel {
    pub app_instance_id: String,
    pub display_name: String,
}

/// Lightweight card row in a history snapshot.
///
/// Never embeds full text, HTML, RTF, or image byte payloads; full content is fetched on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteCardViewModel {
    pub id: i64,
    pub created_at_ms: i64,
    pub kind: PasteKind,
    pub preview: String,
    pub title: Option<String>,
    pub source_app: Option<String>,
    pub source_icon_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub color_argb: Option<i32>,
    pub file_count: Option<u32>,
    pub char_count: Option<u32>,
    pub url_title: Option<String>,
    pub url_raw: Option<String>,
    pub primary_file_name: Option<String>,
    pub primary_file_path: Option<String>,
    pub external_folder_name: Option<String>,
    pub is_ref_files: bool,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub rich_background_argb: Option<i32>,
    pub rich_preview_html: Option<String>,
    pub rich_preview_rtf: Option<String>,
    pub size_bytes: i64,
    pub favorite: bool,
    pub is_remote: bool,
    pub is_loading: bool,
    /// `true` when this item is an image card currently displaying a cloud inline thumbnail whose
    /// full-resolution original blob has not yet been downloaded locally.
    pub cloud_original_pending: bool,
}

impl PasteCardViewModel {
    pub fn from_paste_data(paste: &PasteData, assets: &PasteAssetResolver) -> Self {
        let kind = PasteKind::from_paste_type(paste.paste_type());
        let appear = paste.paste_appear_item.as_ref();

        let (preview, char_count) = match appear {
            Some(PasteItem::Text(text)) => (
                bounded_preview(&text.text),
                u32::try_from(text.text.chars().count()).ok(),
            ),
            Some(item @ (PasteItem::Html(_) | PasteItem::Rtf(_))) => {
                let extracted = reader::get_text(item);
                let count = u32::try_from(extracted.chars().count()).ok();
                (bounded_preview(&extracted), count)
            }
            Some(item) => (bounded_preview(&reader::get_summary(item)), None),
            None => (String::new(), None),
        };

        let title = appear
            .and_then(PasteItem::user_edit_name)
            .filter(|name| !name.trim().is_empty());

        let source_icon_path = paste.source.as_deref().and_then(|source| {
            assets
                .find_source_icon_path(&paste.app_instance_id, source)
                .map(|path| path.to_string_lossy().into_owned())
        });

        let first_existing_file = match appear {
            Some(item @ (PasteItem::Images(_) | PasteItem::Files(_))) => assets
                .resolve_file_paths(item)
                .into_iter()
                .find(|path| path.exists()),
            _ => None,
        };

        let primary_file_path = first_existing_file
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());

        let (image_width, image_height) = match (appear, first_existing_file.as_ref()) {
            (Some(PasteItem::Images(_)), Some(path)) if path.is_file() => read_image_size(path)
                .map(|(w, h)| (Some(w), Some(h)))
                .unwrap_or((None, None)),
            _ => (None, None),
        };

        let thumbnail_path = match appear {
            Some(PasteItem::Images(_)) => first_existing_file
                .as_ref()
                .filter(|path| path.is_file())
                .map(|path| path.to_string_lossy().into_owned()),
            Some(item @ PasteItem::Url(_)) => {
                let coordinate = PasteCoordinate {
                    id: paste.id,
                    app_instance_id: paste.app_instance_id.clone(),
                    create_time: paste.create_time,
                };
                assets
                    .url_rendering_file_path(item, &coordinate)
                    .map(|path| path.to_string_lossy().into_owned())
            }
            _ => None,
        };

        let ext_folder_name = appear.and_then(|item| assets.external_folder_name(item));

        let is_ref_files = matches!(
            appear,
            Some(PasteItem::Files(files) | PasteItem::Images(files)) if files.base_path.is_some()
        );

        let rich_background_argb = match appear {
            Some(PasteItem::Html(h)) => {
                let bg = h.background_color();
                (bg != 0).then_some(bg)
            }
            Some(PasteItem::Rtf(r)) => {
                let bg = r.background_color();
                (bg != 0).then_some(bg)
            }
            _ => None,
        };

        let rich_preview_html = match appear {
            Some(PasteItem::Html(h)) => {
                crate::rich_text::truncate_html_for_preview(&h.html, MAX_RICH_PREVIEW_BYTES)
            }
            _ => None,
        };

        let rich_preview_rtf = match appear {
            Some(PasteItem::Rtf(r))
                if !r.rtf.is_empty() && r.rtf.len() <= MAX_RICH_PREVIEW_BYTES =>
            {
                Some(r.rtf.clone())
            }
            _ => None,
        };

        let color_argb = match appear {
            Some(PasteItem::Color(color)) => Some(color.color),
            _ => None,
        };

        // Kotlin `PasteFiles.getDirectChildrenCount()`: count top-level entries (`fileInfoTreeMap.size`)
        // rather than recursive `files.count` so a single folder containing nested files is treated
        // as 1 item (no multi-file badge or stacked icon).
        let file_count = match appear {
            Some(PasteItem::Files(files) | PasteItem::Images(files)) => {
                let direct_count = if !files.file_info_tree_map.is_empty() {
                    files.file_info_tree_map.len()
                } else {
                    files.relative_path_list.len()
                };
                u32::try_from(direct_count).ok()
            }
            _ => None,
        };

        let (url_title, url_raw) = match appear {
            Some(PasteItem::Url(url)) => {
                let title = url
                    .title()
                    .as_deref()
                    .and_then(|value| bounded_text(value, MAX_URL_TITLE_CHARS));
                (title, Some(url.url.clone()))
            }
            _ => (None, None),
        };

        let primary_file_name = match appear {
            Some(PasteItem::Files(files) | PasteItem::Images(files)) => {
                files.file_info_tree_map.keys().next().cloned().or_else(|| {
                    files.relative_path_list.first().and_then(|rel| {
                        let candidate = if files.base_path.is_some() {
                            rel.rsplit('/').next()
                        } else {
                            rel.rsplit(['/', '\\']).next()
                        };
                        candidate
                            .filter(|name| !name.is_empty())
                            .map(ToOwned::to_owned)
                    })
                })
            }
            _ => None,
        };

        Self {
            id: paste.id,
            created_at_ms: paste.create_time,
            kind,
            preview,
            title,
            source_app: paste.source.clone(),
            source_icon_path,
            thumbnail_path,
            color_argb,
            file_count,
            char_count,
            url_title,
            url_raw,
            primary_file_name,
            primary_file_path,
            external_folder_name: ext_folder_name,
            is_ref_files,
            image_width,
            image_height,
            rich_background_argb,
            rich_preview_html,
            rich_preview_rtf,
            size_bytes: paste.size,
            favorite: paste.favorite,
            is_remote: paste.remote,
            is_loading: paste.paste_state == paste_state::LOADING,
            cloud_original_pending: paste.is_cloud_original_pending(),
        }
    }
}

/// Tag presentation record mirroring SQLite `TagEntity` / Kotlin `PasteTag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteTagViewModel {
    pub id: i64,
    pub name: String,
    pub color: i64,
    pub sort_order: i64,
}

impl From<PasteTag> for PasteTagViewModel {
    fn from(tag: PasteTag) -> Self {
        Self {
            id: tag.id,
            name: tag.name,
            color: tag.color,
            sort_order: tag.sort_order,
        }
    }
}

/// On-demand full detail view model for a single clipboard item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteDetailViewModel {
    pub id: i64,
    pub created_at_ms: i64,
    pub kind: PasteKind,
    pub title: Option<String>,
    pub source_app: Option<String>,
    pub source_icon_path: Option<String>,
    pub full_text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub url_title: Option<String>,
    pub color_argb: Option<i32>,
    pub image_path: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub file_paths: Vec<String>,
    pub size_bytes: i64,
    pub favorite: bool,
    pub is_remote: bool,
    /// `true` when this image item currently holds a cloud thumbnail pending full original download.
    pub cloud_original_pending: bool,
    pub tag_ids: Vec<i64>,
}

impl PasteDetailViewModel {
    pub fn from_paste_data(
        paste: &PasteData,
        tag_ids: Vec<i64>,
        assets: &PasteAssetResolver,
    ) -> Self {
        let kind = PasteKind::from_paste_type(paste.paste_type());
        let appear = paste.paste_appear_item.as_ref();

        let title = appear
            .and_then(PasteItem::user_edit_name)
            .filter(|name| !name.trim().is_empty());

        let source_icon_path = paste.source.as_deref().and_then(|source| {
            assets
                .find_source_icon_path(&paste.app_instance_id, source)
                .map(|path| path.to_string_lossy().into_owned())
        });

        let mut full_text = None;
        let mut html = None;
        let mut rtf = None;
        let mut url = None;
        let mut url_title = None;
        let mut color_argb = None;
        let mut image_path = None;
        let mut image_width = None;
        let mut image_height = None;
        let mut file_paths = Vec::new();

        let mut inspect_item = |item: &PasteItem| match item {
            PasteItem::Text(t) => {
                if full_text.is_none() {
                    full_text = Some(t.text.clone());
                }
            }
            PasteItem::Html(h) => {
                if html.is_none() {
                    html = Some(h.html.clone());
                }
                if full_text.is_none() {
                    let extracted = reader::get_text(item);
                    if !extracted.is_empty() {
                        full_text = Some(extracted);
                    }
                }
            }
            PasteItem::Rtf(r) => {
                if rtf.is_none() {
                    rtf = Some(r.rtf.clone());
                }
                if full_text.is_none() {
                    let extracted = reader::get_text(item);
                    if !extracted.is_empty() {
                        full_text = Some(extracted);
                    }
                }
            }
            PasteItem::Url(u) => {
                if url.is_none() {
                    url = Some(u.url.clone());
                }
                if url_title.is_none() {
                    url_title = u
                        .title()
                        .as_deref()
                        .and_then(|value| bounded_text(value, MAX_URL_TITLE_CHARS));
                }
            }
            PasteItem::Color(c) => {
                if color_argb.is_none() {
                    color_argb = Some(c.color);
                }
            }
            PasteItem::Images(_) => {
                if image_path.is_none() {
                    let resolved = assets.resolve_file_paths(item);
                    if let Some(first) = resolved.iter().find(|p| p.is_file()) {
                        if let Some((w, h)) = read_image_size(first) {
                            image_width = Some(w);
                            image_height = Some(h);
                        }
                        image_path = Some(first.to_string_lossy().into_owned());
                    }
                    if file_paths.is_empty() {
                        file_paths = resolved
                            .into_iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect();
                    }
                }
            }
            PasteItem::Files(_) => {
                if file_paths.is_empty() {
                    file_paths = assets
                        .resolve_file_paths(item)
                        .into_iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                }
            }
        };

        if let Some(item) = appear {
            inspect_item(item);
        }
        for item in &paste.paste_collection.paste_items {
            inspect_item(item);
        }

        Self {
            id: paste.id,
            created_at_ms: paste.create_time,
            kind,
            title,
            source_app: paste.source.clone(),
            source_icon_path,
            full_text,
            html,
            rtf,
            url,
            url_title,
            color_argb,
            image_path,
            image_width,
            image_height,
            file_paths,
            size_bytes: paste.size,
            favorite: paste.favorite,
            is_remote: paste.remote,
            cloud_original_pending: paste.is_cloud_original_pending(),
            tag_ids,
        }
    }
}

/// Stable `(created_at_ms, id)` keyset cursor for history pagination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl From<PastePageCursor> for HistoryCursor {
    fn from(cursor: PastePageCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

impl From<HistoryCursor> for PastePageCursor {
    fn from(cursor: HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

/// Parameters for querying or subscribing to a bounded window of clipboard history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    /// Caller-owned monotonic generation number; stale responses with an older generation are
    /// discarded before reaching the UI.
    pub generation: u64,
    /// Free-text search query; whitespace splits into prefix-matched FTS terms.
    pub search_text: String,
    /// Optional paste kind filter; empty matches all kinds.
    pub kind_filter: Vec<PasteKind>,
    /// `Some(true)` for local pastes only, `Some(false)` for remote only, `None` for all.
    pub local_only: Option<bool>,
    /// Optional tag ID filter (`TagEntity.id`).
    pub tag_id: Option<i64>,
    /// Bounded window size (0 defaults to [`DEFAULT_HISTORY_LIMIT`]; capped at [`MAX_HISTORY_LIMIT`]).
    pub limit: u32,
    /// Optional `(created_at_ms, id)` cursor for fetching the next page.
    pub after: Option<HistoryCursor>,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            generation: 0,
            search_text: String::new(),
            kind_filter: Vec::new(),
            local_only: None,
            tag_id: None,
            limit: DEFAULT_HISTORY_LIMIT,
            after: None,
        }
    }
}

impl HistoryQuery {
    /// Clamps `limit` to `1..=MAX_HISTORY_LIMIT`, substituting [`DEFAULT_HISTORY_LIMIT`] for 0.
    pub fn effective_limit(&self) -> i64 {
        let clamped = if self.limit == 0 {
            DEFAULT_HISTORY_LIMIT
        } else {
            self.limit.min(MAX_HISTORY_LIMIT)
        };
        i64::from(clamped)
    }

    pub fn is_unfiltered_recent(&self) -> bool {
        self.search_text.trim().is_empty()
            && self.kind_filter.is_empty()
            && self.local_only.is_none()
            && self.tag_id.is_none()
    }

    pub fn to_paste_page_query(&self) -> PastePageQuery {
        let search_terms = if self.search_text.trim().is_empty() {
            Vec::new()
        } else {
            search_content::create_search_terms(&self.search_text)
        };
        let paste_type_codes: Vec<i32> = self
            .kind_filter
            .iter()
            .filter_map(|kind| kind.to_paste_type_code())
            .collect();
        let include_unknown_paste_type = self.kind_filter.contains(&PasteKind::Unknown);
        PastePageQuery {
            search_terms,
            local: self.local_only,
            paste_type_codes,
            include_unknown_paste_type,
            tag_id: self.tag_id,
            limit: self.effective_limit(),
            after: self.after.map(PastePageCursor::from),
        }
    }
}

/// Self-contained, revisioned snapshot of the current bounded history window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySnapshot {
    /// Strictly increasing revision published by Rust.
    pub revision: u64,
    /// Echo of the [`HistoryQuery::generation`] that produced this snapshot.
    pub query_generation: u64,
    /// Bounded list of lightweight card view models in stable `(created_at_ms DESC, id DESC)` order.
    pub items: Vec<PasteCardViewModel>,
    /// Cursor of the last item in `items` when more rows exist after this page.
    pub next_cursor: Option<HistoryCursor>,
    /// Convenience flag matching `next_cursor.is_some()`.
    pub has_more: bool,
}

/// Controls which clipboard representations are written when copying or pasting a history item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasteWriteMode {
    /// Use the application's configured write scope (`appConfig.json`).
    #[default]
    Default,
    /// Write only the primary representation (for example, plain text without rich flavors).
    PrimaryOnly,
}

/// Result of a clipboard write / paste command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteWriteOutcome {
    pub paste_id: i64,
    pub written_to_clipboard: bool,
    /// `true` when the clipboard write succeeded and the native shell may close the panel and
    /// dispatch a paste keystroke (or let the user paste manually if permission is unavailable).
    pub ready_to_paste: bool,
}

fn bounded_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{truncated}…"))
    } else {
        Some(truncated)
    }
}

fn bounded_preview(raw: &str) -> String {
    bounded_text(raw, MAX_PREVIEW_CHARS).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::properties;

    use super::*;

    #[test]
    fn bounded_preview_truncates_utf8_safely() {
        let long = "你".repeat(MAX_PREVIEW_CHARS + 10);
        let preview = bounded_preview(&long);
        assert_eq!(preview.chars().count(), MAX_PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn history_query_clamps_limit_bounds() {
        let zero = HistoryQuery {
            limit: 0,
            ..Default::default()
        };
        assert_eq!(zero.effective_limit(), i64::from(DEFAULT_HISTORY_LIMIT));

        let huge = HistoryQuery {
            limit: 10_000,
            ..Default::default()
        };
        assert_eq!(huge.effective_limit(), i64::from(MAX_HISTORY_LIMIT));
    }

    #[test]
    fn file_count_uses_direct_children_not_recursive_descendant_count() {
        use crosspaste_core::paste::{FileInfoTree, PasteCollection, create};
        use indexmap::IndexMap;

        let dir = tempfile::tempdir().unwrap();
        let paths = PasteAssetResolver::from_root(dir.path().to_path_buf());

        let mut nested = IndexMap::new();
        for i in 0..12 {
            nested.insert(
                format!("file_{i}.txt"),
                FileInfoTree::File {
                    size: 100,
                    hash: format!("h{i}"),
                },
            );
        }
        let mut root_map = IndexMap::new();
        root_map.insert(
            "MyFolder".to_owned(),
            FileInfoTree::Dir {
                tree: nested,
                size: 1200,
                hash: "dirhash".to_owned(),
            },
        );
        let folder_item = create::files(
            vec!["application/x-java-file-list".into()],
            Some(dir.path().to_string_lossy().into_owned()),
            vec!["MyFolder".into()],
            root_map,
            None,
        );
        // Recursive count is 12, direct top-level children count is 1.
        assert_eq!(folder_item.count, 12);

        let paste = PasteData {
            id: 42,
            app_instance_id: "local".into(),
            paste_appear_item: Some(PasteItem::Files(folder_item)),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::FILE.code,
            size: 1200,
            hash: "dirhash".into(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Finder".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };

        let card = PasteCardViewModel::from_paste_data(&paste, &paths);
        assert_eq!(card.file_count, Some(1));
        assert_eq!(card.primary_file_name.as_deref(), Some("MyFolder"));
    }

    #[test]
    fn large_html_paste_keeps_truncated_rich_preview() {
        use crosspaste_core::paste::{PasteCollection, create};

        let dir = tempfile::tempdir().unwrap();
        let paths = PasteAssetResolver::from_root(dir.path().to_path_buf());

        let mut large_html = String::from("<html><body style=\"background-color:#1E1E1E;\">");
        for i in 0..250 {
            large_html.push_str(&format!(
                "<p><b>Item {i}</b>: <span style=\"color:#60A5FA;\">value_{i}</span> with extra copy content</p>"
            ));
        }
        large_html.push_str("</body></html>");
        assert!(large_html.len() > MAX_RICH_PREVIEW_BYTES);

        let mut extra = serde_json::Map::new();
        extra.insert(
            properties::BACKGROUND.to_owned(),
            serde_json::json!(0xFF1E_1E1E_u32 as i32),
        );
        let html_item = create::html(vec!["text/html".into()], large_html, Some(extra));
        let paste = PasteData {
            id: 99,
            app_instance_id: "local".into(),
            paste_appear_item: Some(PasteItem::Html(html_item)),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::HTML.code,
            size: 30_000,
            hash: "htmlhash".into(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Safari".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };

        let card = PasteCardViewModel::from_paste_data(&paste, &paths);
        let preview_html = card
            .rich_preview_html
            .expect("large HTML should retain a bounded rich preview");
        assert!(preview_html.len() <= MAX_RICH_PREVIEW_BYTES);
        assert!(preview_html.contains("Item 0"));
        assert!(preview_html.contains("<b>"));
        assert_eq!(card.rich_background_argb, Some(0xFF1E_1E1E_u32 as i32));
    }

    #[test]
    fn history_query_segments_cjk_search_terms_like_fts_index() {
        let query = HistoryQuery {
            search_text: "富文本同步".into(),
            ..HistoryQuery::default()
        };
        let search = query.to_paste_page_query();
        assert_eq!(
            search.search_terms,
            search_content::create_search_terms("富文本同步")
        );
        assert!(
            search.search_terms.len() > 1,
            "multi-word CJK query must be dictionary-segmented for FTS5 matching"
        );
    }

    #[test]
    fn windows_backslash_relative_path_extracts_clean_primary_file_name() {
        use crosspaste_core::paste::{PasteCollection, create};

        let dir = tempfile::tempdir().unwrap();
        let paths = PasteAssetResolver::from_root(dir.path().to_path_buf());
        let files_item = create::files(
            vec!["application/x-file-list".into()],
            None,
            vec![
                r"LIVE-WIN\2026-12-08\21\winnative2mac_1_35mb.bin".into(),
                r"LIVE-WIN\2026-12-08\21\说明-winNative2mac.txt".into(),
            ],
            Default::default(),
            None,
        );
        let paste = PasteData {
            id: 21,
            app_instance_id: "LIVE-WIN".into(),
            paste_appear_item: Some(PasteItem::Files(files_item)),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::FILE.code,
            size: 1_415_785,
            hash: "winfiles".into(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Explorer".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };

        let card = PasteCardViewModel::from_paste_data(&paste, &paths);
        assert_eq!(
            card.primary_file_name.as_deref(),
            Some("winnative2mac_1_35mb.bin")
        );
        assert_eq!(
            card.preview,
            "winnative2mac_1_35mb.bin, 说明-winNative2mac.txt"
        );
    }

    #[test]
    fn reference_file_with_literal_backslash_preserves_original_name() {
        use crosspaste_core::paste::{PasteCollection, create};

        let dir = tempfile::tempdir().unwrap();
        let paths = PasteAssetResolver::from_root(dir.path().to_path_buf());
        let files_item = create::files(
            vec!["application/x-file-list".into()],
            Some("/tmp/downloads".into()),
            vec![r"client\invoice.pdf".into(), r"vendor\invoice.pdf".into()],
            Default::default(),
            None,
        );
        let paste = PasteData {
            id: 22,
            app_instance_id: "mac-local".into(),
            paste_appear_item: Some(PasteItem::Files(files_item)),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::FILE.code,
            size: 40_000_000,
            hash: "reffiles".into(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Finder".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };

        let card = PasteCardViewModel::from_paste_data(&paste, &paths);
        assert_eq!(
            card.primary_file_name.as_deref(),
            Some(r"client\invoice.pdf")
        );
        assert_eq!(card.preview, r"client\invoice.pdf, vendor\invoice.pdf");
    }

    #[test]
    fn oversized_url_title_is_bounded_while_user_edit_name_is_preserved() {
        use crosspaste_core::paste::{ExtraInfo, PasteCollection, create};
        use serde_json::Value;

        let dir = tempfile::tempdir().unwrap();
        let paths = PasteAssetResolver::from_root(dir.path().to_path_buf());

        let huge_url_title = "标".repeat(MAX_URL_TITLE_CHARS + 5_000);
        let long_user_name = "名".repeat(MAX_URL_TITLE_CHARS + 200);
        let mut extra = ExtraInfo::new();
        extra.insert(properties::TITLE.to_owned(), Value::String(huge_url_title));

        let mut appear_item = PasteItem::Url(create::url(
            vec!["Unicode String".into()],
            "https://example.com/archive.tar.gz",
            Some(extra),
        ));
        appear_item.set_user_edit_name(long_user_name.clone());
        let paste = PasteData {
            id: 26,
            app_instance_id: "local".into(),
            paste_appear_item: Some(appear_item),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::URL.code,
            size: 73_139_224,
            hash: "huge-url-title".into(),
            create_time: 1_700_000_000_000,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Google Chrome".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };

        let card = PasteCardViewModel::from_paste_data(&paste, &paths);
        let card_url_title = card.url_title.as_deref().expect("bounded url_title");
        assert_eq!(card_url_title.chars().count(), MAX_URL_TITLE_CHARS + 1);
        assert!(card_url_title.ends_with('…'));
        assert_eq!(card.title.as_deref(), Some(long_user_name.as_str()));
        assert_eq!(
            card.url_raw.as_deref(),
            Some("https://example.com/archive.tar.gz")
        );

        let detail = PasteDetailViewModel::from_paste_data(&paste, Vec::new(), &paths);
        let detail_url_title = detail
            .url_title
            .as_deref()
            .expect("bounded detail url_title");
        assert_eq!(detail_url_title.chars().count(), MAX_URL_TITLE_CHARS + 1);
        assert!(detail_url_title.ends_with('…'));
        assert_eq!(detail.title.as_deref(), Some(long_user_name.as_str()));
    }
}
