//! Local control-plane subsystem: CLI IPC server, MCP server, process plugins, and PID file.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crosspaste_core::app_info::AppInfo;
use crosspaste_mcp::{DesktopMcpServer, McpServerDeps};
use crosspaste_platform::image::ImageWriter;
use crosspaste_plugin::{
    BundledPluginInstaller, PluginEnvironment, PluginRepository, ProcessPluginExecutor,
    ProcessPluginRunner, plugin_extra_path_dirs,
};

use crate::bootstrap::Bootstrap;
use crate::cli::{
    CliEndpointFile, CliPairingService, CliRouterState, CliServer, dev_cli_endpoint_pointer_path,
};
use crate::mcp_bridge::AppMcpBridge;
use crate::paste::AppPluginPasteSink;
use crate::pid_file::DesktopPidFileService;
use crate::platform_utils::platform;

use super::LaunchMode;
use super::paste::PasteSubsystem;
use super::storage::StorageContext;
use super::sync::SyncSubsystem;

/// Local control surfaces and auxiliary lifecycle services owned by [`super::AppModule`].
pub(super) struct ControlSubsystem {
    pub(super) cli_server: Arc<CliServer>,
    pub(super) mcp_server: Arc<DesktopMcpServer>,
    pub(super) plugin_repository: Arc<PluginRepository>,
    pub(super) plugin_runner: Arc<ProcessPluginRunner>,
    bundled_plugin_installer: Arc<BundledPluginInstaller>,
    plugin_init_task: Option<tokio::task::JoinHandle<()>>,
    pid_file: DesktopPidFileService,
}

impl ControlSubsystem {
    pub(super) fn new(
        bootstrap: &Bootstrap,
        app_info: &AppInfo,
        storage: &StorageContext,
        paste: &PasteSubsystem,
        sync: &SyncSubsystem,
        image_writer: Arc<dyn ImageWriter>,
    ) -> Self {
        let plugin_environment =
            PluginEnvironment::desktop_default(platform().clone(), app_info.app_version.clone());
        let plugin_repository = Arc::new(PluginRepository::new(
            plugin_environment,
            storage.plugin_state_dao.clone(),
            storage.user_data_path_provider.clone(),
        ));
        let extra_dirs = plugin_extra_path_dirs(&plugin_repository.environment().platform);
        let plugin_executor = ProcessPluginExecutor::new(extra_dirs);
        let plugin_paste_sink = Arc::new(AppPluginPasteSink::new(
            paste.paste_release_service.clone(),
            paste.pasteboard_service.clone(),
        ));
        let plugin_runner = Arc::new(ProcessPluginRunner::new(
            app_info.app_instance_id.clone(),
            plugin_repository.environment().clone(),
            plugin_executor,
            plugin_paste_sink,
            storage.paste_tag_dao.clone(),
            storage.user_data_path_provider.clone(),
        ));
        let bundled_plugin_installer = Arc::new(BundledPluginInstaller::new(
            plugin_repository.plugins_directory(),
        ));

        let mut mcp_protected_paths = vec![bootstrap.user_dir.clone(), bootstrap.data_dir.clone()];
        if let Ok(default_user_dir) = crate::paths::installed_default_user_dir() {
            mcp_protected_paths.push(default_user_dir);
        }
        let mcp_bridge = Arc::new(
            AppMcpBridge::new(
                sync.paste_sender(storage),
                storage.config_manager.clone(),
                paste.open_graph_scheduler.clone(),
                paste.clean_scheduler.drain_notifier(),
            )
            .with_protected_paths(mcp_protected_paths),
        );
        let mcp_server = Arc::new(DesktopMcpServer::new(
            i32::from(bootstrap.config.mcp.port),
            McpServerDeps {
                app_info: app_info.clone(),
                paste_dao: storage.paste_dao.clone(),
                paste_tag_dao: storage.paste_tag_dao.clone(),
                sync_runtime_info_dao: storage.sync_runtime_info_dao.clone(),
                path_provider: storage.user_data_path_provider.clone(),
                image_writer: image_writer.clone(),
                app_bridge: Some(mcp_bridge),
            },
        ));

        let cli_pairing_service = Arc::new(CliPairingService::new(
            app_info.app_instance_id.clone(),
            storage.config_manager.clone(),
            sync.discovery.clone(),
            sync.pairing_protocol_v3_service.clone(),
            sync.sync_client_api.clone(),
            sync.sync_manager.clone(),
        ));
        let cli_router_state = CliRouterState {
            app_info: app_info.clone(),
            cli_pairing_service,
            config_manager: storage.config_manager.clone(),
            supports_paste_copy: Arc::new(AtomicBool::new(false)),
            apply_launch_at_login: Arc::new(AtomicBool::new(false)),
            pasteboard_service: paste.pasteboard_service.clone(),
            paste_dao: storage.paste_dao.clone(),
            paste_release_service: paste.paste_release_service.clone(),
            paste_tag_dao: storage.paste_tag_dao.clone(),
            open_graph_scheduler: paste.open_graph_scheduler.clone(),
            sync_manager: sync.sync_manager.clone(),
            sync_runtime_info_dao: storage.sync_runtime_info_dao.clone(),
            user_data_path_provider: storage.user_data_path_provider.clone(),
            image_writer,
            image_transcode_semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
        };
        // Always publish `cli-endpoint.json` inside `bootstrap.user_dir` (alongside `app.lock` and
        // `appConfig.json`), decoupling endpoint discovery from custom/migrated `storagePath` and
        // avoiding any debug/release mismatch or exposure on shared/non-NTFS storage volumes.
        let cli_endpoint_file = CliEndpointFile::new(
            &bootstrap.user_dir,
            dev_cli_endpoint_pointer_path(&bootstrap.user_dir),
        );
        let cli_server = Arc::new(CliServer::new(cli_router_state, cli_endpoint_file, None));

        Self {
            cli_server,
            mcp_server,
            plugin_repository,
            plugin_runner,
            bundled_plugin_installer,
            plugin_init_task: None,
            pid_file: DesktopPidFileService::new(&bootstrap.user_dir),
        }
    }

    pub(super) async fn start_cli_server(
        &self,
        mode: LaunchMode,
        has_pasteboard: bool,
    ) -> io::Result<()> {
        self.cli_server
            .set_supports_paste_copy(mode == LaunchMode::Gui && has_pasteboard);
        if let Err(error) = self.cli_server.start().await {
            if mode == LaunchMode::Headless {
                return Err(error);
            }
            tracing::warn!(
                %error,
                "CLI server failed to start in GUI mode; continuing without local CLI socket"
            );
        }
        Ok(())
    }

    pub(super) fn spawn_plugin_init(&mut self) {
        let bundled_installer = self.bundled_plugin_installer.clone();
        let plugin_repository = self.plugin_repository.clone();
        self.plugin_init_task = Some(tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || bundled_installer.install()).await;
            plugin_repository.reload().await;
        }));
    }

    pub(super) async fn start_mcp_if_enabled(&self, storage: &StorageContext) {
        if storage.config_manager.current().mcp.enabled
            && let Err(error) = self.mcp_server.start().await
        {
            tracing::warn!(%error, "MCP server failed to start on launch");
        }
    }

    pub(super) fn start_pid_file(&mut self) -> io::Result<()> {
        self.pid_file.start()
    }

    pub(super) async fn abort_plugin_init(&mut self) {
        if let Some(task) = self.plugin_init_task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    pub(super) fn stop_pid_file(&mut self) {
        self.pid_file.stop();
    }

    pub(super) async fn stop_servers(&self) {
        self.cli_server.stop().await;
        self.mcp_server.stop().await;
    }
}
