//! Application-layer [`McpAppBridge`] implementation wiring `crosspaste-mcp` into `AppModule`'s
//! `PasteService`, sync sender, and live non-file size limit / protected paths.

use std::path::PathBuf;
use std::sync::Arc;

use crosspaste_mcp::{McpAppBridge, McpSyncFuture};
use crosspaste_storage::paste::{PasteEditRequest, TagLinkOutcome, UnifiedEditOutcome};

use crate::app_module::PasteSender;
use crate::config::ConfigManager;
use crate::net::client_api::ClientApiError;
use crate::paste::paste_service::PasteService;
use crate::sync::paste_receive::non_file_limit_bytes;

pub(crate) struct AppMcpBridge {
    paste_service: Arc<PasteService>,
    paste_sender: PasteSender,
    config_manager: Arc<ConfigManager>,
    protected_paths: Vec<PathBuf>,
}

impl AppMcpBridge {
    pub(crate) fn new(
        paste_service: Arc<PasteService>,
        paste_sender: PasteSender,
        config_manager: Arc<ConfigManager>,
    ) -> Self {
        Self {
            paste_service,
            paste_sender,
            config_manager,
            protected_paths: Vec::new(),
        }
    }

    pub(crate) fn with_protected_paths(mut self, paths: Vec<PathBuf>) -> Self {
        self.protected_paths = paths;
        self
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
                    .send_file_paste_with_policy(paste_id, &target, false)
                    .await
                    .map(|_| ())
                    .map_err(|err| format_client_api_error(&err))
            } else {
                sender
                    .send_paste_with_policy(paste_id, &target, false)
                    .await
                    .map_err(|err| format_client_api_error(&err))
            }
        })
    }

    fn on_paste_deleted(&self) {
        self.paste_service.notify_delete_drain();
    }

    fn on_url_paste_edited(&self, paste_id: i64) {
        self.paste_service.enqueue_open_graph(paste_id);
    }

    fn edit_paste(
        &self,
        paste_id: i64,
        request: &PasteEditRequest<'_>,
    ) -> Option<Result<UnifiedEditOutcome, String>> {
        Some(
            self.paste_service
                .edit_paste(paste_id, request.clone())
                .map_err(|err| err.to_string()),
        )
    }

    fn delete_paste(&self, paste_id: i64) -> Option<Result<bool, String>> {
        Some(
            self.paste_service
                .delete_paste_if_active(paste_id)
                .map_err(|err| err.to_string()),
        )
    }

    fn bind_paste_tag(&self, paste_id: i64, tag_id: i64) -> Option<Result<TagLinkOutcome, String>> {
        Some(
            self.paste_service
                .bind_paste_tag(paste_id, tag_id)
                .map_err(|err| err.to_string()),
        )
    }

    fn unbind_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Option<Result<TagLinkOutcome, String>> {
        Some(
            self.paste_service
                .unbind_paste_tag(paste_id, tag_id)
                .map_err(|err| err.to_string()),
        )
    }

    fn max_non_file_paste_bytes(&self) -> Option<i64> {
        let max_mb = self
            .config_manager
            .current()
            .sync
            .max_non_file_paste_size_mib;
        Some(non_file_limit_bytes(max_mb))
    }

    fn protected_paths(&self) -> Vec<PathBuf> {
        let mut paths = self.protected_paths.clone();
        let storage = self.config_manager.current().storage;
        if !storage.use_default_path {
            let custom = storage.custom_path.trim();
            if !custom.is_empty() {
                paths.push(PathBuf::from(custom));
            }
        }
        paths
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

    #[test]
    fn app_mcp_bridge_routes_edit_delete_and_tag_links_through_paste_service() {
        use std::borrow::Cow;

        use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, create, paste_state};
        use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
        use crosspaste_storage::paste::files::url_rendering_target_path;
        use crosspaste_storage::paste::{EditPrecondition, PasteContentPatch};

        use crate::app_module::AppModule;
        use crate::bootstrap::Bootstrap;
        use crate::config::AppConfig;
        use crate::state::AppState;

        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.sync.port = 0;
        config.sync.enable_discovery = false;
        config.pasteboard.listening = false;
        config.general.enable_auto_start_up = false;
        config.general.enable_url_preview = false;
        let bootstrap = Bootstrap {
            user_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            app_instance_id: "mcp-bridge-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config,
            state: AppState::default(),
        };
        let app = AppModule::new_with_pasteboard(bootstrap, None).unwrap();
        let bridge = AppMcpBridge::new(
            app.paste_service().clone(),
            app.paste_sender(),
            app.config_manager().clone(),
        );

        let url_item = PasteItem::Url(create::url(
            vec!["application/x-java-url".into()],
            "https://old.example.com",
            None,
        ));
        let paste_id = app
            .paste_dao()
            .create_paste_data(
                &PasteData {
                    app_instance_id: "mcp-bridge-test".into(),
                    paste_type: url_item.paste_type().code,
                    paste_appear_item: Some(url_item.clone()),
                    paste_collection: PasteCollection::default(),
                    hash: url_item.hash().to_owned(),
                    size: url_item.size(),
                    create_time: 1_700_000_000_000,
                    paste_state: paste_state::LOADED,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        let stored = app
            .paste_dao()
            .get_loaded_paste_data(paste_id)
            .unwrap()
            .unwrap();
        let render_path = url_rendering_target_path(
            stored.paste_appear_item.as_ref().unwrap(),
            &stored.paste_coordinate(),
            app.user_data_path_provider(),
        )
        .unwrap();
        std::fs::create_dir_all(render_path.parent().unwrap()).unwrap();
        std::fs::write(&render_path, b"stale-preview").unwrap();

        // 1. Edit via bridge routes through PasteService and clears stale URL rendering cache.
        let edit_req = PasteEditRequest {
            content: Some(PasteContentPatch::Auto(Cow::Borrowed(
                "https://updated.example.com",
            ))),
            title: Some("Bridge Edited"),
            precondition: EditPrecondition::Hash(&stored.hash),
        };
        let outcome = bridge
            .edit_paste(paste_id, &edit_req)
            .expect("AppMcpBridge must override edit_paste")
            .unwrap();
        assert!(matches!(
            outcome,
            UnifiedEditOutcome::Updated(ref applied) if applied.url_changed
        ));
        assert!(!render_path.exists());

        // 2. Tag bind/unbind via bridge are idempotent and reflected in PasteService.
        let tag = app
            .paste_service()
            .create_tag_with_default_color("MCPTag")
            .unwrap();
        assert_eq!(
            bridge.bind_paste_tag(paste_id, tag.id).unwrap().unwrap(),
            TagLinkOutcome::Changed
        );
        assert_eq!(
            bridge.bind_paste_tag(paste_id, tag.id).unwrap().unwrap(),
            TagLinkOutcome::AlreadyInState
        );
        assert_eq!(
            app.paste_service().get_paste_tags(paste_id).unwrap(),
            vec![tag.id]
        );
        assert_eq!(
            bridge.unbind_paste_tag(paste_id, tag.id).unwrap().unwrap(),
            TagLinkOutcome::Changed
        );
        assert!(
            app.paste_service()
                .get_paste_tags(paste_id)
                .unwrap()
                .is_empty()
        );

        // 3. Active delete via bridge soft-deletes once and returns false on repeat.
        assert!(bridge.delete_paste(paste_id).unwrap().unwrap());
        assert!(!bridge.delete_paste(paste_id).unwrap().unwrap());
        assert!(app.paste_service().get_paste(paste_id).unwrap().is_none());
    }
}
