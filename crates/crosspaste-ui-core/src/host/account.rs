use std::sync::Arc;

use crate::account::{
    AccountActionOutcome, AccountListener, AccountService, AccountSnapshot,
    AccountSubscriptionHandle, EmailCodeStartOutcome,
};
use crate::error::UiError;

use super::AppHost;

impl AppHost {
    fn account_service(&self) -> Result<Arc<AccountService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.account
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    pub fn current_account(&self) -> Result<AccountSnapshot, UiError> {
        Ok(self.account_service()?.current_snapshot())
    }

    pub fn subscribe_account(
        &self,
        listener: Arc<dyn AccountListener>,
    ) -> Result<AccountSubscriptionHandle, UiError> {
        Ok(self.account_service()?.subscribe(listener))
    }

    pub fn account_start_email_code(&self, email: &str) -> Result<EmailCodeStartOutcome, UiError> {
        Ok(self.account_service()?.start_email_code(email))
    }

    pub fn account_begin_sign_in_attempt(&self) -> Result<u64, UiError> {
        Ok(self.account_service()?.begin_sign_in_attempt())
    }

    pub fn account_verify_email_code(
        &self,
        email: &str,
        challenge_id: &str,
        code: &str,
        attempt: u64,
    ) -> Result<AccountActionOutcome, UiError> {
        Ok(self
            .account_service()?
            .verify_email_code(email, challenge_id, code, attempt))
    }

    pub fn account_cancel_pending_sign_in(&self) -> Result<(), UiError> {
        self.account_service()?.cancel_pending_sign_in();
        Ok(())
    }

    pub fn account_refresh_page(&self) -> Result<(), UiError> {
        self.account_service()?.refresh_account_page();
        Ok(())
    }

    pub fn account_reset_page_state(&self) -> Result<(), UiError> {
        self.account_service()?.reset_account_page_state();
        Ok(())
    }

    pub fn account_remove_device(&self, device_id: &str) -> Result<AccountActionOutcome, UiError> {
        Ok(self.account_service()?.remove_device(device_id))
    }

    pub fn account_sign_out(&self) -> Result<(), UiError> {
        self.account_service()?.sign_out();
        Ok(())
    }

    pub fn account_delete(&self) -> Result<AccountActionOutcome, UiError> {
        Ok(self.account_service()?.delete_account())
    }

    pub fn account_dismiss_removed_notice(&self) -> Result<(), UiError> {
        self.account_service()?.dismiss_removed_from_account();
        Ok(())
    }

    pub fn account_dismiss_cloud_sync_alert(&self) -> Result<(), UiError> {
        self.account_service()?.dismiss_cloud_sync_alert();
        Ok(())
    }

    pub fn account_check_session_if_due(&self) -> Result<(), UiError> {
        self.account_service()?.check_session_if_due();
        Ok(())
    }

    /// Returns the latest snapshot of active cloud blob transfers and structured quota/limit notices.
    pub fn cloud_transfer_state_snapshot(
        &self,
    ) -> Result<crosspaste_app::sync::cloud::CloudTransferStateSnapshot, UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok(app.cloud_transfer_state().snapshot())
    }

    /// Triggers on-demand download of the full-resolution original image(s) for `paste_id` when
    /// it currently displays an inline cloud thumbnail (`cloudOriginalPending == true`).
    /// Returns `true` when the original is now available locally.
    pub fn ensure_cloud_original_image_loaded(&self, paste_id: i64) -> Result<bool, UiError> {
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        let loaded =
            runtime.block_on(paste_service.ensure_cloud_original_image_loaded(paste_id))?;
        Ok(loaded.is_some())
    }
}
