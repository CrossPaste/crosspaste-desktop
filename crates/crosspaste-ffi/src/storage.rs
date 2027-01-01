use std::sync::Arc;

use crosspaste_ui_core as ui;

use crate::history::PasteKind;

// MARK: - Storage Management, Migration, Export & Import

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CleanTimeOptionViewModel {
    pub index: i32,
    pub days: i32,
    pub quantity: i32,
    pub unit_key: String,
}

impl From<ui::CleanTimeOptionViewModel> for CleanTimeOptionViewModel {
    fn from(o: ui::CleanTimeOptionViewModel) -> Self {
        Self {
            index: o.index,
            days: o.days,
            quantity: o.quantity,
            unit_key: o.unit_key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TextRetentionOptionViewModel {
    pub minutes: i32,
    pub quantity: i32,
    pub unit_key: String,
}

impl From<ui::TextRetentionOptionViewModel> for TextRetentionOptionViewModel {
    fn from(o: ui::TextRetentionOptionViewModel) -> Self {
        Self {
            minutes: o.minutes,
            quantity: o.quantity,
            unit_key: o.unit_key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StorageStatisticsViewModel {
    pub paste_count: i64,
    pub paste_size_bytes: i64,
    pub paste_size_formatted: String,
    pub text_count: i64,
    pub text_size_bytes: i64,
    pub text_size_formatted: String,
    pub color_count: i64,
    pub color_size_bytes: i64,
    pub color_size_formatted: String,
    pub url_count: i64,
    pub url_size_bytes: i64,
    pub url_size_formatted: String,
    pub html_count: i64,
    pub html_size_bytes: i64,
    pub html_size_formatted: String,
    pub rtf_count: i64,
    pub rtf_size_bytes: i64,
    pub rtf_size_formatted: String,
    pub image_count: i64,
    pub image_size_bytes: i64,
    pub image_size_formatted: String,
    pub file_count: i64,
    pub file_size_bytes: i64,
    pub file_size_formatted: String,
}

impl From<ui::StorageStatisticsViewModel> for StorageStatisticsViewModel {
    fn from(s: ui::StorageStatisticsViewModel) -> Self {
        Self {
            paste_count: s.paste_count,
            paste_size_bytes: s.paste_size_bytes,
            paste_size_formatted: s.paste_size_formatted,
            text_count: s.text_count,
            text_size_bytes: s.text_size_bytes,
            text_size_formatted: s.text_size_formatted,
            color_count: s.color_count,
            color_size_bytes: s.color_size_bytes,
            color_size_formatted: s.color_size_formatted,
            url_count: s.url_count,
            url_size_bytes: s.url_size_bytes,
            url_size_formatted: s.url_size_formatted,
            html_count: s.html_count,
            html_size_bytes: s.html_size_bytes,
            html_size_formatted: s.html_size_formatted,
            rtf_count: s.rtf_count,
            rtf_size_bytes: s.rtf_size_bytes,
            rtf_size_formatted: s.rtf_size_formatted,
            image_count: s.image_count,
            image_size_bytes: s.image_size_bytes,
            image_size_formatted: s.image_size_formatted,
            file_count: s.file_count,
            file_size_bytes: s.file_size_bytes,
            file_size_formatted: s.file_size_formatted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportRequest {
    pub kinds: Vec<PasteKind>,
    pub only_tagged: bool,
    pub max_file_size_mib: Option<i64>,
    pub export_dir: String,
}

impl From<ExportRequest> for ui::ExportRequest {
    fn from(r: ExportRequest) -> Self {
        Self {
            kinds: r.kinds.into_iter().map(Into::into).collect(),
            only_tagged: r.only_tagged,
            max_file_size_mib: r.max_file_size_mib,
            export_dir: r.export_dir,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExportResult {
    Success {
        file_name: String,
        exported_count: u64,
    },
    Partial {
        file_name: String,
        exported_count: u64,
    },
    Empty,
    Failed {
        message: String,
    },
}

impl From<ui::ExportResult> for ExportResult {
    fn from(r: ui::ExportResult) -> Self {
        match r {
            ui::ExportResult::Success {
                file_name,
                exported_count,
            } => Self::Success {
                file_name,
                exported_count,
            },
            ui::ExportResult::Partial {
                file_name,
                exported_count,
            } => Self::Partial {
                file_name,
                exported_count,
            },
            ui::ExportResult::Empty => Self::Empty,
            ui::ExportResult::Failed { message } => Self::Failed { message },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ImportResult {
    Completed {
        success_count: u64,
        total_count: u64,
    },
    Failed {
        message: String,
    },
}

impl From<ui::ImportResult> for ImportResult {
    fn from(r: ui::ImportResult) -> Self {
        match r {
            ui::ImportResult::Completed {
                success_count,
                total_count,
            } => Self::Completed {
                success_count,
                total_count,
            },
            ui::ImportResult::Failed { message } => Self::Failed { message },
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait TransferProgressListener: Send + Sync + 'static {
    fn on_progress(&self, progress: f32);
}

pub(crate) struct TransferProgressListenerBridge {
    pub(crate) foreign: Arc<dyn TransferProgressListener>,
}

impl ui::TransferProgressListener for TransferProgressListenerBridge {
    fn on_progress(&self, progress: f32) {
        self.foreign.on_progress(progress);
    }
}

#[uniffi::export]
pub fn clean_time_options() -> Vec<CleanTimeOptionViewModel> {
    ui::clean_time_options()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn text_retention_options() -> Vec<TextRetentionOptionViewModel> {
    ui::text_retention_options()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn text_retention_options_for_selection(
    selected_minutes: i32,
) -> Vec<TextRetentionOptionViewModel> {
    ui::text_retention_options_for_selection(selected_minutes)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn format_storage_bytes(bytes: i64) -> String {
    ui::format_storage_bytes(bytes)
}
