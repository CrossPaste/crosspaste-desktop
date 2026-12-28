use std::sync::Arc;

use crosspaste_ui_core as ui;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SyncStatus {
    Running { port: u16 },
    Unavailable { reason: String },
}

impl From<ui::SyncStatus> for SyncStatus {
    fn from(status: ui::SyncStatus) -> Self {
        match status {
            ui::SyncStatus::Running { port } => Self::Running { port },
            ui::SyncStatus::Unavailable { reason } => Self::Unavailable { reason },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::PasteKind> for PasteKind {
    fn from(kind: ui::PasteKind) -> Self {
        match kind {
            ui::PasteKind::Text => Self::Text,
            ui::PasteKind::Html => Self::Html,
            ui::PasteKind::Url => Self::Url,
            ui::PasteKind::Rtf => Self::Rtf,
            ui::PasteKind::Image => Self::Image,
            ui::PasteKind::File => Self::File,
            ui::PasteKind::Color => Self::Color,
            ui::PasteKind::Unknown => Self::Unknown,
        }
    }
}

impl From<PasteKind> for ui::PasteKind {
    fn from(kind: PasteKind) -> Self {
        match kind {
            PasteKind::Text => Self::Text,
            PasteKind::Html => Self::Html,
            PasteKind::Url => Self::Url,
            PasteKind::Rtf => Self::Rtf,
            PasteKind::Image => Self::Image,
            PasteKind::File => Self::File,
            PasteKind::Color => Self::Color,
            PasteKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConnectedDeviceViewModel {
    pub app_instance_id: String,
    pub display_name: String,
}

impl From<ui::ConnectedDeviceViewModel> for ConnectedDeviceViewModel {
    fn from(device: ui::ConnectedDeviceViewModel) -> Self {
        Self {
            app_instance_id: device.app_instance_id,
            display_name: device.display_name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    #[uniffi(default = false)]
    pub cloud_original_pending: bool,
}

impl From<ui::PasteCardViewModel> for PasteCardViewModel {
    fn from(card: ui::PasteCardViewModel) -> Self {
        Self {
            id: card.id,
            created_at_ms: card.created_at_ms,
            kind: card.kind.into(),
            preview: card.preview,
            title: card.title,
            source_app: card.source_app,
            source_icon_path: card.source_icon_path,
            thumbnail_path: card.thumbnail_path,
            color_argb: card.color_argb,
            file_count: card.file_count,
            char_count: card.char_count,
            url_title: card.url_title,
            url_raw: card.url_raw,
            primary_file_name: card.primary_file_name,
            primary_file_path: card.primary_file_path,
            external_folder_name: card.external_folder_name,
            is_ref_files: card.is_ref_files,
            image_width: card.image_width,
            image_height: card.image_height,
            rich_background_argb: card.rich_background_argb,
            rich_preview_html: card.rich_preview_html,
            rich_preview_rtf: card.rich_preview_rtf,
            size_bytes: card.size_bytes,
            favorite: card.favorite,
            is_remote: card.is_remote,
            is_loading: card.is_loading,
            cloud_original_pending: card.cloud_original_pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteTagViewModel {
    pub id: i64,
    pub name: String,
    pub color: i64,
    pub sort_order: i64,
}

impl From<ui::PasteTagViewModel> for PasteTagViewModel {
    fn from(tag: ui::PasteTagViewModel) -> Self {
        Self {
            id: tag.id,
            name: tag.name,
            color: tag.color,
            sort_order: tag.sort_order,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    pub tag_ids: Vec<i64>,
    #[uniffi(default = false)]
    pub cloud_original_pending: bool,
}

impl From<ui::PasteDetailViewModel> for PasteDetailViewModel {
    fn from(detail: ui::PasteDetailViewModel) -> Self {
        Self {
            id: detail.id,
            created_at_ms: detail.created_at_ms,
            kind: detail.kind.into(),
            title: detail.title,
            source_app: detail.source_app,
            source_icon_path: detail.source_icon_path,
            full_text: detail.full_text,
            html: detail.html,
            rtf: detail.rtf,
            url: detail.url,
            url_title: detail.url_title,
            color_argb: detail.color_argb,
            image_path: detail.image_path,
            image_width: detail.image_width,
            image_height: detail.image_height,
            file_paths: detail.file_paths,
            size_bytes: detail.size_bytes,
            favorite: detail.favorite,
            is_remote: detail.is_remote,
            cloud_original_pending: detail.cloud_original_pending,
            tag_ids: detail.tag_ids,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RelativeTimeUnit {
    Now,
    SecondsAgo,
    MinutesAgo,
    HoursAgo,
    DaysAgo,
    WeeksAgo,
    MonthsAgo,
    YearsAgo,
}

impl From<ui::RelativeTimeUnit> for RelativeTimeUnit {
    fn from(unit: ui::RelativeTimeUnit) -> Self {
        match unit {
            ui::RelativeTimeUnit::Now => Self::Now,
            ui::RelativeTimeUnit::SecondsAgo => Self::SecondsAgo,
            ui::RelativeTimeUnit::MinutesAgo => Self::MinutesAgo,
            ui::RelativeTimeUnit::HoursAgo => Self::HoursAgo,
            ui::RelativeTimeUnit::DaysAgo => Self::DaysAgo,
            ui::RelativeTimeUnit::WeeksAgo => Self::WeeksAgo,
            ui::RelativeTimeUnit::MonthsAgo => Self::MonthsAgo,
            ui::RelativeTimeUnit::YearsAgo => Self::YearsAgo,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RelativeTime {
    pub value: Option<u32>,
    pub unit: RelativeTimeUnit,
    pub label: String,
}

impl From<ui::RelativeTime> for RelativeTime {
    fn from(rt: ui::RelativeTime) -> Self {
        Self {
            value: rt.value,
            unit: rt.unit.into(),
            label: rt.label,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct HistoryCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl From<ui::HistoryCursor> for HistoryCursor {
    fn from(cursor: ui::HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

impl From<HistoryCursor> for ui::HistoryCursor {
    fn from(cursor: HistoryCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryQuery {
    pub generation: u64,
    pub search_text: String,
    pub kind_filter: Vec<PasteKind>,
    pub local_only: Option<bool>,
    pub tag_id: Option<i64>,
    pub limit: u32,
    pub after: Option<HistoryCursor>,
}

impl From<HistoryQuery> for ui::HistoryQuery {
    fn from(query: HistoryQuery) -> Self {
        Self {
            generation: query.generation,
            search_text: query.search_text,
            kind_filter: query.kind_filter.into_iter().map(Into::into).collect(),
            local_only: query.local_only,
            tag_id: query.tag_id,
            limit: query.limit,
            after: query.after.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySnapshot {
    pub revision: u64,
    pub query_generation: u64,
    pub items: Vec<PasteCardViewModel>,
    pub next_cursor: Option<HistoryCursor>,
    pub has_more: bool,
}

impl From<ui::HistorySnapshot> for HistorySnapshot {
    fn from(snapshot: ui::HistorySnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            query_generation: snapshot.query_generation,
            items: snapshot.items.into_iter().map(Into::into).collect(),
            next_cursor: snapshot.next_cursor.map(Into::into),
            has_more: snapshot.has_more,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PasteWriteMode {
    Default,
    PrimaryOnly,
}

impl From<PasteWriteMode> for ui::PasteWriteMode {
    fn from(mode: PasteWriteMode) -> Self {
        match mode {
            PasteWriteMode::Default => Self::Default,
            PasteWriteMode::PrimaryOnly => Self::PrimaryOnly,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteWriteOutcome {
    pub paste_id: i64,
    pub written_to_clipboard: bool,
    pub ready_to_paste: bool,
}

impl From<ui::PasteWriteOutcome> for PasteWriteOutcome {
    fn from(outcome: ui::PasteWriteOutcome) -> Self {
        Self {
            paste_id: outcome.paste_id,
            written_to_clipboard: outcome.written_to_clipboard,
            ready_to_paste: outcome.ready_to_paste,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait HistoryListener: Send + Sync {
    fn on_snapshot(&self, snapshot: HistorySnapshot);
}

pub(crate) struct ListenerBridge {
    pub(crate) foreign: Arc<dyn HistoryListener>,
}

impl ui::HistoryListener for ListenerBridge {
    fn on_snapshot(&self, snapshot: ui::HistorySnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct SubscriptionHandle {
    pub(crate) inner: ui::SubscriptionHandle,
}

#[uniffi::export]
impl SubscriptionHandle {
    pub fn set_query(&self, query: HistoryQuery) {
        self.inner.set_query(query.into());
    }

    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DroppedPastePayload {
    pub source: Option<String>,
    pub file_paths: Vec<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
}

impl From<DroppedPastePayload> for ui::DroppedPastePayload {
    fn from(payload: DroppedPastePayload) -> Self {
        Self {
            source: payload.source,
            file_paths: payload
                .file_paths
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect(),
            text: payload.text,
            html: payload.html,
            rtf: payload.rtf,
            url: payload.url,
            image_bytes: payload.image_bytes,
        }
    }
}
