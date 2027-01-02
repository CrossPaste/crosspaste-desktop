//! Local clipboard capture, paste release pipeline, OpenGraph preview, and cleanup subsystem.

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_platform::image::ImageWriter;

use crate::bootstrap::Bootstrap;
use crate::clean::{CleanScheduler, DelayedDeleteCoordinator};
use crate::net::resources_client::DesktopResourcesClient;
use crate::paste::image_handler::DesktopImageHandler;
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::paste_service::PasteService;
use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
use crate::paste::plugin::process_plugin::process_plugins_with_hooks;
use crate::paste::plugin::type_plugin::{
    FilePluginDependencies, PasteWriteScope, type_plugins_with_config,
};
use crate::paste::source_exclusion::DesktopSourceExclusionService;
use crate::paste::transferable_consumer::TransferableConsumer;
use crate::paste::transferable_producer::TransferableProducer;
use crate::paste::{DroppedPastePayload, PasteSourceContext};
use crate::rendering::{OpenGraphScheduler, OpenGraphService};
use crate::sync::TargetSelection;
use crate::sync::paste_receive::non_file_limit_bytes;
use crate::sync::paste_sync_queue::PasteSyncQueue;

use super::storage::StorageContext;

/// Local clipboard monitoring, ingestion, preview rendering, and retention cleanup services.
pub(super) struct PasteSubsystem {
    pub(super) paste_release_service: Arc<PasteReleaseService>,
    pub(super) transferable_consumer: Arc<TransferableConsumer>,
    pub(super) oversized_paste_discarded_tx: tokio::sync::watch::Sender<u64>,
    pub(super) open_graph_scheduler: Arc<OpenGraphScheduler>,
    /// `None` on platforms without a clipboard reader yet.
    pub(super) pasteboard_service: Option<Arc<PasteboardService>>,
    pub(super) clean_scheduler: CleanScheduler,
    pub(super) delayed_delete: Arc<DelayedDeleteCoordinator>,
    pub(super) paste_service: Arc<PasteService>,
}

impl PasteSubsystem {
    pub(super) fn new(
        app_info: &AppInfo,
        storage: &StorageContext,
        bootstrap: &Bootstrap,
        paste_sync_queue: Arc<PasteSyncQueue>,
        image_writer: Arc<dyn ImageWriter>,
        pasteboard: Option<Arc<dyn crosspaste_platform::pasteboard::Pasteboard>>,
    ) -> Self {
        let config = &bootstrap.config;
        let state = &bootstrap.state;
        let (oversized_paste_discarded_tx, _) = tokio::sync::watch::channel(0u64);
        let open_graph_service = Arc::new(OpenGraphService::new(
            storage.config_manager.clone(),
            storage.paste_dao.clone(),
            storage.user_data_path_provider.clone(),
            Arc::new(DesktopImageHandler::new(image_writer.clone())),
            Arc::new(DesktopResourcesClient::new(storage.config_manager.clone())),
        ));
        let open_graph_scheduler = Arc::new(OpenGraphScheduler::new(open_graph_service));
        let paste_release_service = Arc::new(
            PasteReleaseService::new(
                storage.paste_dao.clone(),
                storage.user_data_path_provider.clone(),
                process_plugins_with_hooks(
                    non_file_limit_bytes(config.sync.max_non_file_paste_size_mib),
                    Some(storage.config_manager.clone()),
                    storage.user_data_path_provider.clone(),
                    Some(oversized_paste_discarded_tx.clone()),
                ),
            )
            .with_open_graph(open_graph_scheduler.clone())
            .with_paste_sync(paste_sync_queue),
        );
        let plugins = type_plugins_with_config(
            FilePluginDependencies {
                app_instance_id: app_info.app_instance_id.clone(),
                max_backup_file_size: config.sync.max_backup_file_size_mib,
                user_data_path_provider: storage.user_data_path_provider.clone(),
                image_writer,
            },
            Some(storage.config_manager.clone()),
        );
        let transferable_consumer = Arc::new(TransferableConsumer::new(
            app_info.app_instance_id.clone(),
            storage.paste_dao.clone(),
            paste_release_service.clone(),
            plugins.clone(),
        ));
        let transferable_producer = Arc::new(TransferableProducer::new(plugins));
        let pasteboard_service = pasteboard.map(|pasteboard| {
            Arc::new(
                PasteboardService::new(
                    pasteboard,
                    transferable_consumer.clone(),
                    transferable_producer,
                    DesktopSourceExclusionService::from_lists(
                        config.pasteboard.source_exclusions.clone(),
                        config.pasteboard.source_exclusion_patterns.clone(),
                    ),
                    PasteboardConfig {
                        enable_pasteboard_listening: config.pasteboard.listening,
                        last_pasteboard_change_count: state.last_pasteboard_change_count,
                        paste_write_scope: PasteWriteScope::from_paste_primary_type_only(
                            config.pasteboard.primary_type_only,
                        ),
                        content_types: config.pasteboard.content_type_flags(),
                    },
                )
                .with_local_icon_cache(
                    app_info.app_instance_id.clone(),
                    storage.user_data_path_provider.clone(),
                )
                .with_config_manager(storage.config_manager.clone())
                .with_state_manager(storage.state_manager.clone()),
            )
        });
        let delayed_delete = Arc::new(DelayedDeleteCoordinator::new(
            storage.paste_dao.clone(),
            storage.task_dao.clone(),
        ));
        let clean_scheduler = CleanScheduler::new(
            storage.paste_dao.clone(),
            storage.task_dao.clone(),
            storage.config_manager.clone(),
        )
        .with_pasteboard_service(pasteboard_service.clone());
        let paste_service = Arc::new(
            PasteService::new(
                app_info.app_instance_id.clone(),
                storage.paste_dao.clone(),
                storage.paste_tag_dao.clone(),
                storage.user_data_path_provider.clone(),
                paste_release_service.clone(),
                pasteboard_service.clone(),
                delayed_delete.clone(),
                clean_scheduler.drain_notifier(),
            )
            .with_open_graph_scheduler(open_graph_scheduler.clone()),
        );

        Self {
            paste_release_service,
            transferable_consumer,
            oversized_paste_discarded_tx,
            open_graph_scheduler,
            pasteboard_service,
            clean_scheduler,
            delayed_delete,
            paste_service,
        }
    }

    pub(super) fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        let source = payload.source.clone();
        let contents = payload.into_pasteboard_contents();
        if contents.representations.is_empty() {
            return Ok(None);
        }
        self.transferable_consumer.consume(
            &contents,
            PasteSourceContext {
                source,
                remote: false,
                target_selection: TargetSelection::AllEligible,
                drag_and_drop: true,
            },
        )
    }

    pub(super) fn start_pasteboard(&self) {
        if let Some(pasteboard_service) = &self.pasteboard_service {
            pasteboard_service.start();
        }
    }

    pub(super) fn start_background_tasks(&mut self) {
        self.open_graph_scheduler.start();
        self.clean_scheduler.start();
        self.delayed_delete
            .resume_pending(&tokio::runtime::Handle::current());
    }

    pub(super) fn notify_system_wake(&self) {
        self.clean_scheduler.notify_system_wake();
    }

    pub(super) fn stop_pasteboard(&self) {
        if let Some(pasteboard_service) = &self.pasteboard_service {
            pasteboard_service.stop();
        }
    }

    pub(super) async fn stop_background_tasks(&mut self) {
        self.open_graph_scheduler.stop().await;
        self.delayed_delete.abort_all();
        self.clean_scheduler.stop().await;
    }
}
