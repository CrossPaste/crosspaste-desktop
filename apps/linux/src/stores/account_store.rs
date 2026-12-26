//! GTK-free cloud account store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `AccountStore.swift` and Windows `AccountStore.cs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    AccountActionOutcome, AccountListener, AccountSnapshot, AppHost, EmailCodeStartOutcome,
    UiError, account_is_valid_email, account_is_valid_email_code, account_normalize_email,
    account_sanitize_email_code,
};

use crate::mailbox::CoalescedSubscription;
use crate::stores::CancelableSubscription;

/// Two-step email verification sign-in flow matching macOS and Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountEmailSignInStep {
    EmailInput,
    CodeInput,
}

/// Abstract host seam for [`AccountStore`].
pub trait AccountHost: Send + Sync {
    fn current_account(&self) -> Result<AccountSnapshot, UiError>;
    fn subscribe_account(
        &self,
        listener: Arc<dyn AccountListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl AccountHost for AppHost {
    fn current_account(&self) -> Result<AccountSnapshot, UiError> {
        AppHost::current_account(self)
    }

    fn subscribe_account(
        &self,
        listener: Arc<dyn AccountListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_account(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

/// App-scoped GTK-free store for the signed-in CrossPaste Cloud account, email sign-in modal
/// flow, active devices, and account management actions.
pub struct AccountStore {
    snapshot: AccountSnapshot,
    attached: bool,
    applied_revision: u64,
    subscription: CoalescedSubscription<AccountSnapshot>,

    // Sign-in modal flow state
    sign_in_modal_visible: bool,
    email_step: AccountEmailSignInStep,
    email_input: String,
    normalized_email: String,
    challenge_id: Option<String>,
    code_input: String,
    sign_in_busy: bool,
    sign_in_error: Option<String>,
    resend_remaining_seconds: u32,
    resend_deadline: Option<Instant>,
    flow_generation: Arc<AtomicU64>,
    last_attempted_code: Option<String>,

    // Account management page mutation state
    removing_device_id: Option<String>,
    remove_device_error: Option<String>,
    deleting_account: bool,
    delete_account_error: Option<String>,
}

impl Default for AccountStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AccountStore {
    pub fn new() -> Self {
        Self {
            snapshot: AccountSnapshot::default(),
            attached: false,
            applied_revision: 0,
            subscription: CoalescedSubscription::new(),
            sign_in_modal_visible: false,
            email_step: AccountEmailSignInStep::EmailInput,
            email_input: String::new(),
            normalized_email: String::new(),
            challenge_id: None,
            code_input: String::new(),
            sign_in_busy: false,
            sign_in_error: None,
            resend_remaining_seconds: 0,
            resend_deadline: None,
            flow_generation: Arc::new(AtomicU64::new(0)),
            last_attempted_code: None,
            removing_device_id: None,
            remove_device_error: None,
            deleting_account: false,
            delete_account_error: None,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn AccountHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        self.attached = true;
        self.applied_revision = 0;
        if let Ok(initial) = host.current_account() {
            self.apply_snapshot(initial);
        }
        self.subscription
            .attach(schedule_wakeup, |listener| host.subscribe_account(listener))
    }

    pub fn detach(&mut self) {
        self.subscription.detach();
        self.attached = false;
        self.resend_deadline = None;
        self.resend_remaining_seconds = 0;
    }

    /// Drains the latest coalesced account snapshot. Returns `true` if a newer revision was applied.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(next) = self.subscription.take_latest() else {
            return false;
        };
        self.apply_snapshot(next)
    }

    pub fn apply_snapshot(&mut self, next: AccountSnapshot) -> bool {
        if next.revision < self.applied_revision {
            return false;
        }
        self.applied_revision = next.revision;
        let signed_in = next.signed_in;
        self.snapshot = next;
        if signed_in && self.sign_in_modal_visible {
            self.reset_sign_in_flow();
            self.sign_in_modal_visible = false;
        }
        true
    }

    pub fn snapshot(&self) -> &AccountSnapshot {
        &self.snapshot
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    #[cfg(test)]
    pub fn is_sign_in_modal_visible(&self) -> bool {
        self.sign_in_modal_visible
    }

    pub fn email_step(&self) -> AccountEmailSignInStep {
        self.email_step
    }

    pub fn email_input(&self) -> &str {
        &self.email_input
    }

    pub fn normalized_email(&self) -> &str {
        &self.normalized_email
    }

    pub fn code_input(&self) -> &str {
        &self.code_input
    }

    pub fn is_sign_in_busy(&self) -> bool {
        self.sign_in_busy
    }

    pub fn sign_in_error(&self) -> Option<&str> {
        self.sign_in_error.as_deref()
    }

    pub fn resend_remaining_seconds(&self) -> u32 {
        self.resend_remaining_seconds
    }

    pub fn is_email_input_valid(&self) -> bool {
        account_is_valid_email(&self.email_input)
    }

    pub fn is_code_input_complete(&self) -> bool {
        account_is_valid_email_code(&self.code_input)
    }

    pub fn removing_device_id(&self) -> Option<&str> {
        self.removing_device_id.as_deref()
    }

    pub fn remove_device_error(&self) -> Option<&str> {
        self.remove_device_error.as_deref()
    }

    pub fn clear_remove_device_error(&mut self) {
        self.remove_device_error = None;
    }

    pub fn is_deleting_account(&self) -> bool {
        self.deleting_account
    }

    pub fn delete_account_error(&self) -> Option<&str> {
        self.delete_account_error.as_deref()
    }

    pub fn clear_delete_account_error(&mut self) {
        self.delete_account_error = None;
    }

    pub fn clear_page_errors(&mut self) {
        self.remove_device_error = None;
        self.delete_account_error = None;
    }

    // ========================================================================
    // Sign-in Flow Transitions
    // ========================================================================

    pub fn open_sign_in_modal(&mut self) {
        self.reset_sign_in_flow();
        self.sign_in_modal_visible = true;
    }

    /// Closes the sign-in modal. Returns `true` when the caller should invoke
    /// `account_cancel_pending_sign_in` on the host.
    pub fn close_sign_in_modal(&mut self) -> bool {
        let should_cancel =
            self.sign_in_busy || self.email_step != AccountEmailSignInStep::EmailInput;
        self.reset_sign_in_flow();
        self.sign_in_modal_visible = false;
        should_cancel
    }

    /// Shared monotonic generation token checked by background sign-in workers immediately before
    /// invoking blocking FFI methods so a superseded worker never mutates host sign-in state.
    pub fn flow_generation_token(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.flow_generation)
    }

    fn current_flow_generation(&self) -> u64 {
        self.flow_generation.load(Ordering::Acquire)
    }

    fn advance_flow_generation(&self) -> u64 {
        self.flow_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    /// Navigates back from code input to email input. Returns `true` to cancel any pending sign-in.
    pub fn back_to_email_input(&mut self) -> bool {
        self.advance_flow_generation();
        self.sign_in_busy = false;
        self.sign_in_error = None;
        self.challenge_id = None;
        self.code_input.clear();
        self.last_attempted_code = None;
        self.resend_deadline = None;
        self.resend_remaining_seconds = 0;
        self.email_step = AccountEmailSignInStep::EmailInput;
        true
    }

    pub fn update_email_input(&mut self, value: String) {
        if self.email_input != value {
            self.email_input = value;
            self.sign_in_error = None;
        }
    }

    /// Updates code input with Unicode digit sanitization. When 6 digits are reached for a new
    /// code while idle on the code step, marks the store busy and returns
    /// `Some((generation, email, challenge_id, code))` for auto-submission.
    pub fn update_code_input(&mut self, raw: &str) -> Option<(u64, String, String, String)> {
        let sanitized = account_sanitize_email_code(raw);
        self.code_input = sanitized.clone();
        self.sign_in_error = None;
        if sanitized.len() < 6 {
            self.last_attempted_code = None;
            return None;
        }
        if self.email_step == AccountEmailSignInStep::CodeInput
            && !self.sign_in_busy
            && self.last_attempted_code.as_deref() != Some(sanitized.as_str())
        {
            return self.begin_verify_email_code();
        }
        None
    }

    /// Validates and begins requesting a verification code. Returns `Some((generation, email))`
    /// when the caller should spawn `account_start_email_code`.
    pub fn begin_send_email_code(
        &mut self,
        is_resend: bool,
        invalid_email_msg: &str,
    ) -> Option<(u64, String)> {
        if self.sign_in_busy {
            return None;
        }
        if is_resend && self.resend_remaining_seconds > 0 {
            return None;
        }
        let target_email = account_normalize_email(&self.email_input);
        if !account_is_valid_email(&target_email) {
            self.sign_in_error = Some(invalid_email_msg.to_owned());
            return None;
        }
        let generation = self.advance_flow_generation();
        self.sign_in_error = None;
        self.sign_in_busy = true;
        Some((generation, target_email))
    }

    /// Applies the outcome of `account_start_email_code`. Returns `true` if the generation matched
    /// and state was updated.
    pub fn finish_send_email_code(
        &mut self,
        generation: u64,
        is_resend: bool,
        target_email: String,
        outcome: Result<EmailCodeStartOutcome, String>,
        fallback_error: &str,
        now: Instant,
    ) -> bool {
        if self.current_flow_generation() != generation {
            return false;
        }
        self.sign_in_busy = false;
        match outcome {
            Ok(res) => {
                if let Some(challenge_id) = res.challenge_id {
                    self.email_input = target_email.clone();
                    self.normalized_email = target_email;
                    self.challenge_id = Some(challenge_id);
                    self.code_input.clear();
                    self.last_attempted_code = None;
                    self.email_step = AccountEmailSignInStep::CodeInput;
                    self.start_resend_countdown(res.retry_after_seconds.max(1), now);
                } else {
                    if is_resend && res.retry_after_seconds > 0 {
                        self.start_resend_countdown(res.retry_after_seconds, now);
                    }
                    self.sign_in_error = Some(
                        res.error_message
                            .unwrap_or_else(|| fallback_error.to_owned()),
                    );
                }
            }
            Err(err) => {
                self.sign_in_error = Some(if err.is_empty() {
                    fallback_error.to_owned()
                } else {
                    err
                });
            }
        }
        true
    }

    /// Validates and begins verifying the 6-digit code. Returns
    /// `Some((generation, email, challenge_id, code))` when the caller should spawn verify.
    pub fn begin_verify_email_code(&mut self) -> Option<(u64, String, String, String)> {
        if self.sign_in_busy || self.email_step != AccountEmailSignInStep::CodeInput {
            return None;
        }
        let challenge_id = self.challenge_id.clone()?;
        let code = account_sanitize_email_code(&self.code_input);
        if !account_is_valid_email_code(&code) {
            return None;
        }
        let target_email = account_normalize_email(if self.normalized_email.is_empty() {
            &self.email_input
        } else {
            &self.normalized_email
        });
        let generation = self.advance_flow_generation();
        self.last_attempted_code = Some(code.clone());
        self.sign_in_error = None;
        self.sign_in_busy = true;
        Some((generation, target_email, challenge_id, code))
    }

    /// Applies the outcome of `account_verify_email_code`. Returns `(applied, signed_in_ok)`.
    pub fn finish_verify_email_code(
        &mut self,
        generation: u64,
        outcome: Result<AccountActionOutcome, String>,
        fallback_error: &str,
    ) -> (bool, bool) {
        if self.current_flow_generation() != generation {
            return (false, false);
        }
        self.sign_in_busy = false;
        match outcome {
            Ok(res) if res.ok => {
                self.reset_sign_in_flow();
                self.sign_in_modal_visible = false;
                (true, true)
            }
            Ok(res) if res.stale => (true, false),
            Ok(res) => {
                self.sign_in_error = Some(
                    res.error_message
                        .unwrap_or_else(|| fallback_error.to_owned()),
                );
                (true, false)
            }
            Err(err) => {
                self.sign_in_error = Some(if err.is_empty() {
                    fallback_error.to_owned()
                } else {
                    err
                });
                (true, false)
            }
        }
    }

    pub fn tick_resend_countdown(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.resend_deadline else {
            self.resend_remaining_seconds = 0;
            return false;
        };
        if now >= deadline {
            self.resend_deadline = None;
            self.resend_remaining_seconds = 0;
            false
        } else {
            let remaining = deadline.duration_since(now).as_secs_f64().ceil() as u32;
            self.resend_remaining_seconds = remaining;
            true
        }
    }

    // ========================================================================
    // Account Page Mutations
    // ========================================================================

    pub fn begin_remove_device(&mut self, device_id: String) -> bool {
        if self.removing_device_id.is_some() || self.deleting_account {
            return false;
        }
        self.removing_device_id = Some(device_id);
        self.remove_device_error = None;
        true
    }

    pub fn finish_remove_device(
        &mut self,
        outcome: Result<AccountActionOutcome, String>,
        fallback_error: &str,
    ) {
        self.removing_device_id = None;
        match outcome {
            Ok(res) if res.ok => {}
            Ok(res) => {
                self.remove_device_error = Some(
                    res.error_message
                        .unwrap_or_else(|| fallback_error.to_owned()),
                );
            }
            Err(err) => {
                self.remove_device_error = Some(if err.is_empty() {
                    fallback_error.to_owned()
                } else {
                    err
                });
            }
        }
    }

    pub fn begin_delete_account(&mut self) -> bool {
        if self.deleting_account {
            return false;
        }
        self.deleting_account = true;
        self.delete_account_error = None;
        true
    }

    pub fn finish_delete_account(
        &mut self,
        outcome: Result<AccountActionOutcome, String>,
        fallback_error: &str,
    ) {
        self.deleting_account = false;
        match outcome {
            Ok(res) if res.ok => {}
            Ok(res) => {
                self.delete_account_error = Some(
                    res.error_message
                        .unwrap_or_else(|| fallback_error.to_owned()),
                );
            }
            Err(err) => {
                self.delete_account_error = Some(if err.is_empty() {
                    fallback_error.to_owned()
                } else {
                    err
                });
            }
        }
    }

    fn start_resend_countdown(&mut self, seconds: u32, now: Instant) {
        if seconds == 0 {
            self.resend_deadline = None;
            self.resend_remaining_seconds = 0;
        } else {
            self.resend_deadline = Some(now + Duration::from_secs(u64::from(seconds)));
            self.resend_remaining_seconds = seconds;
        }
    }

    fn reset_sign_in_flow(&mut self) {
        self.advance_flow_generation();
        self.sign_in_busy = false;
        self.sign_in_error = None;
        self.email_step = AccountEmailSignInStep::EmailInput;
        self.email_input.clear();
        self.normalized_email.clear();
        self.challenge_id = None;
        self.code_input.clear();
        self.last_attempted_code = None;
        self.resend_deadline = None;
        self.resend_remaining_seconds = 0;
    }
}

impl Drop for AccountStore {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct NoOpSub;
    impl CancelableSubscription for NoOpSub {
        fn cancel(&self) {}
    }

    struct FakeAccountHost {
        initial: AccountSnapshot,
        listener: Mutex<Option<Arc<dyn AccountListener>>>,
    }

    impl AccountHost for FakeAccountHost {
        fn current_account(&self) -> Result<AccountSnapshot, UiError> {
            Ok(self.initial.clone())
        }

        fn subscribe_account(
            &self,
            listener: Arc<dyn AccountListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(NoOpSub))
        }
    }

    #[test]
    fn account_store_applies_initial_and_coalesced_updates_monotonically() {
        let host = FakeAccountHost {
            initial: AccountSnapshot {
                revision: 2,
                signed_in: true,
                email: Some("alice@example.com".into()),
                avatar_initial: Some("A".into()),
                ..AccountSnapshot::default()
            },
            listener: Mutex::new(None),
        };
        let mut store = AccountStore::new();
        store.attach(&host, || {}).unwrap();
        assert!(store.is_attached());
        assert!(store.snapshot().signed_in);
        assert_eq!(store.snapshot().avatar_initial.as_deref(), Some("A"));

        let listener = host.listener.lock().unwrap().clone().unwrap();
        // Stale revision 1 is ignored.
        listener.on_account_changed(AccountSnapshot {
            revision: 1,
            signed_in: false,
            ..AccountSnapshot::default()
        });
        assert!(!store.drain_mailbox());
        assert!(store.snapshot().signed_in);

        // Newer revision 3 replaces snapshot.
        listener.on_account_changed(AccountSnapshot {
            revision: 3,
            signed_in: false,
            removed_from_account: true,
            ..AccountSnapshot::default()
        });
        assert!(store.drain_mailbox());
        assert!(!store.snapshot().signed_in);
        assert!(store.snapshot().removed_from_account);
    }

    #[test]
    fn account_store_two_step_sign_in_and_generation_guards() {
        let mut store = AccountStore::new();
        let now = Instant::now();
        store.open_sign_in_modal();
        assert!(store.is_sign_in_modal_visible());

        store.update_email_input("not-email".into());
        assert!(store.begin_send_email_code(false, "invalid").is_none());
        assert_eq!(store.sign_in_error(), Some("invalid"));

        store.update_email_input("  Alice@Example.COM ".into());
        let (gen1, email) = store
            .begin_send_email_code(false, "invalid")
            .expect("valid email starts send");
        assert_eq!(email, "alice@example.com");
        assert!(store.is_sign_in_busy());

        assert!(store.finish_send_email_code(
            gen1,
            false,
            email,
            Ok(EmailCodeStartOutcome {
                challenge_id: Some("chg-1".into()),
                retry_after_seconds: 60,
                error_message: None,
            }),
            "failed",
            now,
        ));
        assert_eq!(store.email_step(), AccountEmailSignInStep::CodeInput);
        assert_eq!(store.resend_remaining_seconds(), 60);

        // Unicode digits sanitize and auto-submit on 6 digits.
        let (gen2, _, chg, code) = store
            .update_code_input("１２３-４５６")
            .expect("6 digits auto-submit");
        assert_eq!(chg, "chg-1");
        assert_eq!(code, "123456");

        let (applied, ok) = store.finish_verify_email_code(
            gen2,
            Ok(AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some("Wrong code".into()),
            }),
            "failed",
        );
        assert!(applied && !ok);
        assert_eq!(store.sign_in_error(), Some("Wrong code"));

        // Re-entering same failed code does not re-submit.
        assert!(store.update_code_input("123456").is_none());

        // Closing cancels pending and invalidates stale responses and the shared generation token.
        let token = store.flow_generation_token();
        assert_eq!(token.load(Ordering::Acquire), gen2);
        assert!(store.close_sign_in_modal());
        assert_ne!(token.load(Ordering::Acquire), gen2);
        assert!(!store.is_sign_in_modal_visible());
        assert!(!store.finish_send_email_code(
            gen1,
            false,
            "alice@example.com".into(),
            Ok(EmailCodeStartOutcome {
                challenge_id: Some("late".into()),
                retry_after_seconds: 60,
                error_message: None,
            }),
            "failed",
            now,
        ));
    }
}
