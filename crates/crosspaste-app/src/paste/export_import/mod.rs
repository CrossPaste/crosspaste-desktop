//! Kotlin-compatible clipboard history export and import (`.data` ZIP archives).
//!
//! Ports Kotlin `PasteExportService.kt`, `PasteImportService.kt`, and `CompressUtils.desktop.kt`.
//! Archive layout:
//! - `<appInstanceId>/<1-based-index>/<fileName>[/...]` — streamed file/directory resources
//! - `paste.data` — one Base64-encoded `PasteData::to_stored_json()` JSON line per exported item
//! - `<exportedCount>.count` — empty count marker file

mod archive;
mod export;
mod import;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

pub use export::export_pastes;
pub use import::import_pastes;

/// Parameters for exporting clipboard history into a Kotlin-compatible `.data` archive.
#[derive(Debug, Clone)]
pub struct PasteExportRequest {
    pub types: Vec<i32>,
    pub only_tagged: bool,
    pub max_file_size_bytes: Option<i64>,
    pub export_dir: PathBuf,
}

/// Terminal outcome of an export run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteExportOutcome {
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

/// Terminal outcome of an import run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteImportOutcome {
    Completed {
        success_count: u64,
        total_count: u64,
    },
    Failed {
        message: String,
    },
}
