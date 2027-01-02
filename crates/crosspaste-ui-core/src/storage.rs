//! Shared storage statistics, cleanup options, migration helpers, and export/import
//! presentation contracts.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_app::clean::{
    CLEAN_TIME_OPTIONS, TEXT_RETENTION_OPTIONS, text_retention_options_for_value,
};
use crosspaste_app::paste::export_import::{
    PasteExportOutcome, PasteExportRequest, PasteImportOutcome,
};
use crosspaste_app::paste::paste_service::{PasteService, StorageStatistics};
use crosspaste_core::file_utils::format_bytes;
use crosspaste_core::paste::PasteType;

use crate::error::UiError;
use crate::i18n::LocalizationService;
use crate::model::PasteKind;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};

/// One retention-period option for expiration cleanup (Kotlin `CleanTime`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanTimeOptionViewModel {
    pub index: i32,
    pub days: i32,
    pub quantity: i32,
    pub unit_key: String,
}

/// Returns all 16 Kotlin `CleanTime` options in config-index order.
pub fn clean_time_options() -> Vec<CleanTimeOptionViewModel> {
    CLEAN_TIME_OPTIONS
        .iter()
        .map(|opt| CleanTimeOptionViewModel {
            index: opt.index,
            days: opt.days,
            quantity: opt.quantity,
            unit_key: opt.unit_key.to_owned(),
        })
        .collect()
}

/// One retention-period option for text expiration cleanup (`0` = Forever / disabled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRetentionOptionViewModel {
    pub minutes: i32,
    pub quantity: i32,
    pub unit_key: String,
}

/// Returns all standard text retention presets (`Forever`, 1–30 minutes, 1 hour, 1 day, 1 week,
/// 1 month, 1 year) in ascending duration order.
pub fn text_retention_options() -> Vec<TextRetentionOptionViewModel> {
    TEXT_RETENTION_OPTIONS
        .iter()
        .map(|opt| TextRetentionOptionViewModel {
            minutes: opt.minutes,
            quantity: opt.quantity,
            unit_key: opt.unit_key.to_owned(),
        })
        .collect()
}

/// Returns [`text_retention_options`] plus a sorted synthetic entry when `selected_minutes` is a
/// positive custom CLI-configured value not present in the standard preset list.
pub fn text_retention_options_for_selection(
    selected_minutes: i32,
) -> Vec<TextRetentionOptionViewModel> {
    text_retention_options_for_value(selected_minutes)
        .into_iter()
        .map(|opt| TextRetentionOptionViewModel {
            minutes: opt.minutes,
            quantity: opt.quantity,
            unit_key: opt.unit_key.to_owned(),
        })
        .collect()
}

/// Formats a byte count using Kotlin's `FileUtils.formatBytes` rules.
pub fn format_storage_bytes(bytes: i64) -> String {
    format_bytes(bytes)
}

/// Aggregate storage counts and sizes for the Storage settings page (Kotlin `PasteResourceInfo`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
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

impl From<StorageStatistics> for StorageStatisticsViewModel {
    fn from(info: StorageStatistics) -> Self {
        Self {
            paste_count: info.paste_count,
            paste_size_bytes: info.paste_size,
            paste_size_formatted: format_bytes(info.paste_size),
            text_count: info.text_count,
            text_size_bytes: info.text_size,
            text_size_formatted: format_bytes(info.text_size),
            color_count: info.color_count,
            color_size_bytes: info.color_size,
            color_size_formatted: format_bytes(info.color_size),
            url_count: info.url_count,
            url_size_bytes: info.url_size,
            url_size_formatted: format_bytes(info.url_size),
            html_count: info.html_count,
            html_size_bytes: info.html_size,
            html_size_formatted: format_bytes(info.html_size),
            rtf_count: info.rtf_count,
            rtf_size_bytes: info.rtf_size,
            rtf_size_formatted: format_bytes(info.rtf_size),
            image_count: info.image_count,
            image_size_bytes: info.image_size,
            image_size_formatted: format_bytes(info.image_size),
            file_count: info.file_count,
            file_size_bytes: info.file_size,
            file_size_formatted: format_bytes(info.file_size),
        }
    }
}

/// Parameters for exporting clipboard history from a native shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub kinds: Vec<PasteKind>,
    pub only_tagged: bool,
    pub max_file_size_mib: Option<i64>,
    pub export_dir: String,
}

/// Result of an export run.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Result of an import run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportResult {
    Completed {
        success_count: u64,
        total_count: u64,
    },
    Failed {
        message: String,
    },
}

/// Callback receiving progress updates (`0.0..=1.0`) during export or import.
pub trait TransferProgressListener: Send + Sync + 'static {
    fn on_progress(&self, progress: f32);
}

/// Coordinates serialized export/import execution and localized notification delivery.
pub struct StorageTransferCoordinator {
    export_running: AtomicBool,
    import_running: AtomicBool,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
}

impl StorageTransferCoordinator {
    pub fn new(
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
    ) -> Self {
        Self {
            export_running: AtomicBool::new(false),
            import_running: AtomicBool::new(false),
            localization,
            notifications,
        }
    }

    pub fn run_export(
        &self,
        paste_service: &PasteService,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, UiError> {
        if self
            .export_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(UiError::InvalidInput(
                "export is already in progress".into(),
            ));
        }
        let _guard = FlagReset(&self.export_running);

        let types: Vec<i32> = request
            .kinds
            .into_iter()
            .filter_map(paste_kind_to_code)
            .collect();
        let max_file_size_bytes = request
            .max_file_size_mib
            .map(|mib| mib.max(0).saturating_mul(1024 * 1024));
        let core_request = PasteExportRequest {
            types,
            only_tagged: request.only_tagged,
            max_file_size_bytes,
            export_dir: PathBuf::from(request.export_dir),
        };

        tracing::info!(
            export_dir = %core_request.export_dir.display(),
            only_tagged = core_request.only_tagged,
            type_count = core_request.types.len(),
            "Starting clipboard history export"
        );
        let outcome = paste_service.export_pastes(&core_request, |progress| {
            if let Some(ref cb) = listener {
                cb.on_progress(progress);
            }
        });

        match outcome {
            PasteExportOutcome::Success {
                file_name,
                exported_count,
            } => {
                tracing::info!(file_name = %file_name, exported_count, "Clipboard export succeeded");
                let title = self.localization.translate("export_successful", &[]);
                self.notifications.send(
                    title,
                    Some(file_name.clone()),
                    NotificationMessageType::Success,
                    None,
                );
                Ok(ExportResult::Success {
                    file_name,
                    exported_count,
                })
            }
            PasteExportOutcome::Partial {
                file_name,
                exported_count,
            } => {
                let title = self.localization.translate("export_partial", &[]);
                self.notifications.send(
                    title,
                    Some(file_name.clone()),
                    NotificationMessageType::Warning,
                    None,
                );
                Ok(ExportResult::Partial {
                    file_name,
                    exported_count,
                })
            }
            PasteExportOutcome::Empty => {
                let title = self.localization.translate("nothing_to_export", &[]);
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Warning,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Ok(ExportResult::Empty)
            }
            PasteExportOutcome::Failed { message } => {
                tracing::warn!(error = %message, "Clipboard export failed");
                let title = self.localization.translate("export_fail", &[]);
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Ok(ExportResult::Failed { message })
            }
        }
    }

    pub fn run_import(
        &self,
        paste_service: &PasteService,
        archive_path: &str,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, UiError> {
        if self
            .import_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(UiError::InvalidInput(
                "import is already in progress".into(),
            ));
        }
        let _guard = FlagReset(&self.import_running);

        tracing::info!(archive_path, "Starting clipboard history import");
        let outcome =
            paste_service.import_pastes(PathBuf::from(archive_path).as_path(), |progress| {
                if let Some(ref cb) = listener {
                    cb.on_progress(progress);
                }
            });

        match outcome {
            PasteImportOutcome::Completed {
                success_count,
                total_count,
            } => {
                tracing::info!(success_count, total_count, "Clipboard import completed");
                if success_count > 0 && success_count < total_count {
                    let title = self.localization.translate("import_partial", &[]);
                    self.notifications.send(
                        title,
                        None,
                        NotificationMessageType::Warning,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                } else if success_count > 0 {
                    let title = self.localization.translate("import_successful", &[]);
                    self.notifications.send(
                        title,
                        None,
                        NotificationMessageType::Success,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                } else if total_count > 0 {
                    let title = self.localization.translate("import_fail", &[]);
                    self.notifications.send(
                        title,
                        None,
                        NotificationMessageType::Error,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                } else {
                    let title = self.localization.translate("nothing_to_import", &[]);
                    self.notifications.send(
                        title,
                        None,
                        NotificationMessageType::Warning,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                }
                Ok(ImportResult::Completed {
                    success_count,
                    total_count,
                })
            }
            PasteImportOutcome::Failed { message } => {
                tracing::warn!(archive_path, error = %message, "Clipboard import failed");
                let title = self.localization.translate("import_fail", &[]);
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Ok(ImportResult::Failed { message })
            }
        }
    }
}

struct FlagReset<'a>(&'a AtomicBool);

impl Drop for FlagReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn paste_kind_to_code(kind: PasteKind) -> Option<i32> {
    match kind {
        PasteKind::Text => Some(PasteType::TEXT.code),
        PasteKind::Html => Some(PasteType::HTML.code),
        PasteKind::Url => Some(PasteType::URL.code),
        PasteKind::Rtf => Some(PasteType::RTF.code),
        PasteKind::Image => Some(PasteType::IMAGE.code),
        PasteKind::File => Some(PasteType::FILE.code),
        PasteKind::Color => Some(PasteType::COLOR.code),
        PasteKind::Unknown => None,
    }
}
