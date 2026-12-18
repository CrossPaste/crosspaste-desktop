use std::sync::Arc;

use crate::error::UiError;
use crate::storage::{
    ExportRequest, ExportResult, ImportResult, StorageStatisticsViewModel, TransferProgressListener,
};

use super::AppHost;

impl AppHost {
    /// Returns aggregate counts and byte sizes across active pastes (`tagged_only = false` for
    /// all items, `true` for tagged items only).
    pub fn get_storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatisticsViewModel, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, _) = self.daos()?;
        let filter = if tagged_only { Some(true) } else { None };
        let info = paste_dao.get_paste_resource_info(filter)?;
        Ok(StorageStatisticsViewModel::from(info))
    }

    /// Marks every untagged paste as deleted and immediately reclaims its managed files and
    /// SQLite row (Kotlin `StorageStatisticsView` "Clear now"). Returns the number of items queued.
    pub fn clear_untagged_pastes(&self) -> Result<u64, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok(app.clear_untagged_pastes()?)
    }

    /// Validates a user-selected folder for received large files against the current managed
    /// storage root. Returns the i18n error key on rejection, or `None` when usable.
    pub fn validate_large_file_destination(&self, path: String) -> Result<Option<String>, UiError> {
        let storage_root = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.effective_storage_root().to_path_buf()
        };
        Ok(
            crosspaste_app::storage_migration::validate_large_file_destination(
                std::path::Path::new(&path),
                &storage_root,
            )
            .map(str::to_owned),
        )
    }

    /// Validates a user-selected directory for storage migration. Returns the i18n error key (or
    /// message when disabled in debug builds) on rejection, or `None` when usable.
    pub fn check_storage_migration_path(&self, path: String) -> Result<Option<String>, UiError> {
        let (storage_root, allowed) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (
                app.effective_storage_root().to_path_buf(),
                host.is_storage_migration_allowed(),
            )
        };
        if !allowed {
            return Ok(Some(
                crosspaste_app::storage_migration::DEBUG_MIGRATION_DISABLED_MESSAGE.to_owned(),
            ));
        }
        Ok(crosspaste_app::storage_migration::check_migration_path(
            std::path::Path::new(&path),
            &storage_root,
        )
        .map(str::to_owned))
    }

    /// Stops all services, closes SQLite, migrates managed storage into `target_path` while still
    /// holding `app.lock`, updates `appConfig.json`, removes origin storage directories, and
    /// releases `app.lock` so the shell can relaunch the application cleanly.
    ///
    /// Waits for any in-flight import, export, or untagged-cleanup operation to finish first and
    /// blocks new transfers while migration runs.
    pub fn migrate_storage_and_shutdown(&self, target_path: String) -> Result<(), UiError> {
        if let Some(error_key) = self.check_storage_migration_path(target_path.clone())? {
            return Err(UiError::InvalidInput(error_key));
        }
        let _migration_guard = self
            .storage_lifecycle_lock
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(error_key) = self.check_storage_migration_path(target_path.clone())? {
            return Err(UiError::InvalidInput(error_key));
        }
        self.stop_presentation_services();
        let Some(mut host) = self
            .service_host
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return Err(UiError::HostStopped);
        };
        host.shutdown_and_migrate(std::path::PathBuf::from(target_path))
            .map_err(UiError::InvalidInput)
    }

    /// Exports clipboard history matching `request` into a Kotlin-compatible `.data` archive.
    pub fn export_pastes(
        &self,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, _) = self.daos()?;
        self.storage_transfer
            .run_export(&paste_dao, request, listener)
    }

    /// Imports clipboard history from a Kotlin-compatible `.data` archive into managed storage.
    pub fn import_pastes(
        &self,
        archive_path: String,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_dao, drain_notifier) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (app.paste_dao().clone(), app.clean_delete_drain_notifier())
        };
        let result = self
            .storage_transfer
            .run_import(&paste_dao, &archive_path, listener);
        // Reclaim any rows that failed mid-import and were marked deleted.
        drain_notifier.notify_one();
        result
    }
}
