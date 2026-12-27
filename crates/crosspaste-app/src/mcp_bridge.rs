//! Application-layer [`McpAppBridge`] implementation wiring `crosspaste-mcp` into `AppModule`'s
//! sync sender, OpenGraph scheduler, delete-task drainer, and live non-file size limit.

use std::sync::Arc;

use crosspaste_core::paste::PasteData;
use crosspaste_mcp::{McpAppBridge, McpSyncFuture};
use crosspaste_storage::paste::SqlPasteDao;
use tokio::sync::Notify;

use crate::app_module::PasteSender;
use crate::config::ConfigManager;
use crate::net::client_api::ClientApiError;
use crate::rendering::OpenGraphScheduler;
use crate::sync::cloud::CloudSyncOutboundBridge;
use crate::sync::paste_receive::non_file_limit_bytes;

pub(crate) struct AppMcpBridge {
    paste_sender: PasteSender,
    paste_dao: Arc<SqlPasteDao>,
    config_manager: Arc<ConfigManager>,
    open_graph_scheduler: Arc<OpenGraphScheduler>,
    clean_delete_drain_notifier: Arc<Notify>,
    cloud_bridge: Option<Arc<dyn CloudSyncOutboundBridge>>,
}

impl AppMcpBridge {
    pub(crate) fn new(
        paste_sender: PasteSender,
        paste_dao: Arc<SqlPasteDao>,
        config_manager: Arc<ConfigManager>,
        open_graph_scheduler: Arc<OpenGraphScheduler>,
        clean_delete_drain_notifier: Arc<Notify>,
        cloud_bridge: Option<Arc<dyn CloudSyncOutboundBridge>>,
    ) -> Self {
        Self {
            paste_sender,
            paste_dao,
            config_manager,
            open_graph_scheduler,
            clean_delete_drain_notifier,
            cloud_bridge,
        }
    }
}

impl McpAppBridge for AppMcpBridge {
    fn sync_paste_to_device<'a>(
        &'a self,
        paste_id: i64,
        is_file_type: bool,
        device_id: &'a str,
    ) -> McpSyncFuture<'a> {
        let sender = self.paste_sender.clone();
        let target = device_id.to_owned();
        Box::pin(async move {
            if is_file_type {
                sender
                    .send_file_paste(paste_id, &target)
                    .await
                    .map(|_| ())
                    .map_err(|err| format_client_api_error(&err))
            } else {
                sender
                    .send_paste(paste_id, &target)
                    .await
                    .map_err(|err| format_client_api_error(&err))
            }
        })
    }

    fn on_paste_deleted(&self) {
        self.clean_delete_drain_notifier.notify_one();
    }

    fn on_paste_deleted_data(&self, paste: &PasteData) {
        if let Some(cloud_bridge) = &self.cloud_bridge {
            cloud_bridge.on_user_delete_paste(paste);
        }
    }

    fn on_paste_content_edited(&self, paste_id: i64) {
        if let Some(cloud_bridge) = &self.cloud_bridge
            && let Ok(Some(paste)) = self.paste_dao.get_no_delete_paste_data(paste_id)
        {
            cloud_bridge.on_local_paste_content_edited(&paste);
        }
    }

    fn on_url_paste_edited(&self, paste_id: i64) {
        self.open_graph_scheduler.enqueue(paste_id);
    }

    fn max_non_file_paste_bytes(&self) -> Option<i64> {
        let max_mb = self
            .config_manager
            .current()
            .sync
            .max_non_file_paste_size_mib;
        Some(non_file_limit_bytes(max_mb))
    }
}

fn format_client_api_error(error: &ClientApiError) -> String {
    match error {
        ClientApiError::Failure(fail) => {
            if fail.message.trim().is_empty() {
                format!("Sync failed (error code {}).", fail.error_code)
            } else {
                format!("Sync failed: {} (code {}).", fail.message, fail.error_code)
            }
        }
        ClientApiError::ConnectionRefused => "Connection refused by target device.".to_owned(),
        ClientApiError::RequestTimeout => "Timed out waiting for target device.".to_owned(),
        ClientApiError::EncryptFail => {
            "Failed to encrypt payload for target device (device may no longer be paired)."
                .to_owned()
        }
        ClientApiError::DecryptFail => {
            "Failed to decrypt response from target device (keys may have diverged).".to_owned()
        }
        ClientApiError::TlsPinMismatch => {
            "Target device TLS certificate fingerprint does not match the pinned identity."
                .to_owned()
        }
        ClientApiError::UnknownError => {
            "Sync failed due to an unexpected transport error.".to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::exception::StandardErrorCode as Code;

    use super::*;

    #[test]
    fn format_client_api_error_produces_clear_messages() {
        assert_eq!(
            format_client_api_error(&ClientApiError::ConnectionRefused),
            "Connection refused by target device."
        );
        assert_eq!(
            format_client_api_error(&ClientApiError::RequestTimeout),
            "Timed out waiting for target device."
        );
        assert!(
            format_client_api_error(&ClientApiError::EncryptFail).contains("encrypt"),
            "encrypt failure should mention encryption"
        );
        assert!(
            format_client_api_error(&ClientApiError::DecryptFail).contains("decrypt"),
            "decrypt failure should mention decryption"
        );
        assert!(
            format_client_api_error(&ClientApiError::with_code(
                Code::SYNC_NOT_ALLOW_SEND_BY_USER,
                "disabled"
            ))
            .contains("disabled")
        );
        assert!(
            format_client_api_error(&ClientApiError::with_code(Code::UNKNOWN_ERROR, "   "))
                .contains(&Code::UNKNOWN_ERROR.code().to_string())
        );
    }
}
