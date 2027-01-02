//! Storage, security, and configuration context owned by [`super::AppModule`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_storage::cloud::SqlCloudSyncStore;
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::plugin::PluginStateDao;
use crosspaste_storage::secure::SqlSecureDao;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use crosspaste_storage::task::SqlTaskDao;
use crosspaste_storage::{DB_NAME, Database};

use crate::bootstrap::Bootstrap;
use crate::config::ConfigManager;
use crate::paths;
use crate::secure::SecureStore;
use crate::shortcut_keys::ShortcutKeysManager;
use crate::state::StateManager;

/// Long-lived database, DAO, secure key store, path provider, and user configuration state.
pub(super) struct StorageContext {
    pub(super) database: Arc<Database>,
    pub(super) secure_store: Arc<SecureStore>,
    pub(super) paste_dao: Arc<SqlPasteDao>,
    pub(super) paste_tag_dao: Arc<SqlPasteTagDao>,
    pub(super) cloud_sync_store: Arc<SqlCloudSyncStore>,
    pub(super) sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    pub(super) plugin_state_dao: Arc<PluginStateDao>,
    pub(super) task_dao: Arc<SqlTaskDao>,
    pub(super) user_data_path_provider: Arc<UserDataPathProvider>,
    pub(super) config_manager: Arc<ConfigManager>,
    pub(super) state_manager: Arc<StateManager>,
    pub(super) shortcut_keys_manager: Arc<ShortcutKeysManager>,
    pub(super) effective_storage_root: PathBuf,
}

impl StorageContext {
    /// Opens SQLite, builds all DAOs, initializes the TLS/RSA secure store, and loads
    /// configuration and shortcut managers for `bootstrap`.
    pub(super) fn open(
        bootstrap: &Bootstrap,
        app_info: &AppInfo,
    ) -> Result<Self, crosspaste_storage::Error> {
        let database = Arc::new(Database::open(&bootstrap.data_dir.join(DB_NAME))?);
        let sync_runtime_info_dao = Arc::new(SqlSyncRuntimeInfoDao::new(database.clone()));
        let effective_storage_root = paths::storage_root(&bootstrap.user_dir, &bootstrap.config);
        let user_data_path_provider =
            Arc::new(UserDataPathProvider::new(effective_storage_root.clone()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            database.clone(),
            user_data_path_provider.clone(),
        ));
        let paste_tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
        let cloud_sync_store = Arc::new(SqlCloudSyncStore::new(database.clone()));
        let plugin_state_dao = Arc::new(PluginStateDao::new(database.clone()));
        let task_dao = Arc::new(SqlTaskDao::new(database.clone()));
        let config_manager = Arc::new(ConfigManager::for_user_dir(
            &bootstrap.user_dir,
            bootstrap.config.clone(),
        ));
        let state_manager = Arc::new(StateManager::for_user_dir(
            &bootstrap.user_dir,
            bootstrap.state.clone(),
        ));
        let shortcut_keys_manager =
            Arc::new(ShortcutKeysManager::for_user_dir(&bootstrap.user_dir));
        let secure_store = Arc::new(SecureStore::with_tls_identity(
            Arc::new(bootstrap.secure_key_pair.clone()),
            Arc::new(bootstrap.tls_identity.clone()),
            Arc::new(SqlSecureDao::new(database.clone())),
        ));
        secure_store.warm_caches()?;

        Ok(Self {
            database,
            secure_store,
            paste_dao,
            paste_tag_dao,
            cloud_sync_store,
            sync_runtime_info_dao,
            plugin_state_dao,
            task_dao,
            user_data_path_provider,
            config_manager,
            state_manager,
            shortcut_keys_manager,
            effective_storage_root,
        })
    }

    pub(super) fn effective_storage_root(&self) -> &Path {
        &self.effective_storage_root
    }
}
