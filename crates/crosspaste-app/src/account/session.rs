//! Desktop `CloudSession`: manages persisted account session metadata, in-memory JWT caching
//! with single-flight proactive refresh, clock-skew recovery, HTTP 401 retry, email-code sign-in
//! generation guarding, best-effort device revocation on sign-out, and reactive state publishing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::time::now_epoch_millis;
use tokio::sync::{Mutex as AsyncMutex, watch};
use tracing::{error, info, warn};

use crate::account::client::CloudAccountClient;
use crate::account::content_key::{
    CloudContentKey, CloudContentKeyStore, InMemoryCloudContentKeyStore,
};
use crate::account::device_key::CloudDeviceKey;
use crate::account::rules::{
    is_valid_email, is_valid_email_code, normalize_email, sanitize_email_code,
};
use crate::account::types::{
    AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudEntitlement,
    CloudFailure, CloudPlan, CloudResult, DeviceRegistration, DeviceTokenRequest,
    EmailCodeStartRequest, EmailCodeStartResponse, EmailCodeVerifyRequest, PluginAssertionRequest,
    PluginAssertionResponse, SignInProvider, StoredCloudSession, normalize_entitlements,
};
use crate::state::StateManager;

pub const CHECK_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
pub const TOKEN_REFRESH_LEAD_SECONDS: i64 = 120;
pub const PLUGIN_ASSERTION_REFRESH_LEAD_SECONDS: i64 = 30;
pub const MAX_DEVICES: u32 = 5;

const PLUGIN_ASSERTION_MAX_TTL_SECONDS: i64 = 300;
const MAX_CACHED_PLUGIN_ASSERTIONS: usize = 16;

const MAX_APP_INSTANCE_ID_CHARS: usize = 64;
const MAX_DEVICE_NAME_CHARS: usize = 64;
const MAX_CLIENT_VERSION_CHARS: usize = 32;
const DEFAULT_PERSIST_CLEAR_RETRY_DELAY_MS: u64 = 2_000;
const MAX_PERSIST_CLEAR_RETRY_DELAY_SECS: u64 = 30;

/// Signed-out vs signed-in state exposed to UI services.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudSessionState {
    SignedOut,
    SignedIn {
        account_id: String,
        device_id: String,
        provider: SignInProvider,
        email: Option<String>,
    },
}

/// Combined reactive state emitted by [`CloudSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSessionSnapshot {
    pub state: CloudSessionState,
    pub entitlement: CloudEntitlement,
    pub removed_from_account: bool,
}

/// Persistence seam holding at most one [`StoredCloudSession`].
pub trait CloudSessionStore: Send + Sync {
    fn load(&self) -> Option<StoredCloudSession>;
    fn save(&self, session: StoredCloudSession) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// Default desktop store backed by [`StateManager`] (`state.json`).
pub struct StateCloudSessionStore {
    state_manager: Arc<StateManager>,
}

impl StateCloudSessionStore {
    pub fn new(state_manager: Arc<StateManager>) -> Self {
        Self { state_manager }
    }
}

impl CloudSessionStore for StateCloudSessionStore {
    fn load(&self) -> Option<StoredCloudSession> {
        self.state_manager.current().cloud_session
    }

    fn save(&self, session: StoredCloudSession) -> Result<(), String> {
        self.state_manager
            .update(|state| {
                state.cloud_session = Some(session);
            })
            .map(|_| ())
            .map_err(|err| {
                error!(error = %err, "Failed to persist cloud session to state.json");
                err.to_string()
            })
    }

    fn clear(&self) -> Result<(), String> {
        self.state_manager
            .update(|state| {
                state.cloud_session = None;
            })
            .map(|_| ())
            .map_err(|err| {
                error!(error = %err, "Failed to clear cloud session from state.json");
                err.to_string()
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PinnedSession {
    epoch: u64,
    account_id: String,
    device_id: String,
}

impl PinnedSession {
    fn matches(&self, epoch: u64, session: &StoredCloudSession) -> bool {
        self.epoch == epoch
            && self.account_id == session.account_id
            && self.device_id == session.device_id
    }
}

#[derive(Clone)]
struct CachedAccessToken {
    session_epoch: u64,
    account_id: String,
    device_id: String,
    token: AccessToken,
    issued_at_secs: i64,
    expires_at_secs: i64,
}

impl CachedAccessToken {
    fn is_fresh_at(&self, now_secs: i64) -> bool {
        now_secs >= self.issued_at_secs
            && now_secs
                < self
                    .expires_at_secs
                    .saturating_sub(TOKEN_REFRESH_LEAD_SECONDS)
    }

    fn is_unexpired_at(&self, now_secs: i64) -> bool {
        now_secs >= self.issued_at_secs && now_secs < self.expires_at_secs
    }
}

struct InFlightTokenRefresh {
    session_epoch: u64,
    device_id: String,
    generation: u64,
    rx: watch::Receiver<Option<CloudResult<AccessToken>>>,
    network_request_started: bool,
}

struct TokenState {
    cached: Option<CachedAccessToken>,
    in_flight: Option<InFlightTokenRefresh>,
    generation: u64,
}

#[derive(Clone)]
struct CachedPluginAssertion {
    session_epoch: u64,
    account_id: String,
    device_id: String,
    assertion: PluginAssertionResponse,
    issued_at_secs: i64,
    local_expires_at_secs: i64,
}

impl CachedPluginAssertion {
    fn is_fresh_at(&self, now_secs: i64) -> bool {
        let ttl = self
            .local_expires_at_secs
            .saturating_sub(self.issued_at_secs);
        if ttl <= 0 {
            return false;
        }
        let lead = if ttl > PLUGIN_ASSERTION_REFRESH_LEAD_SECONDS {
            PLUGIN_ASSERTION_REFRESH_LEAD_SECONDS
        } else {
            (ttl / 4).max(1)
        };
        now_secs >= self.issued_at_secs
            && now_secs < self.local_expires_at_secs.saturating_sub(lead)
    }
}

struct InFlightPluginAssertion {
    session_epoch: u64,
    device_id: String,
    generation: u64,
    rx: watch::Receiver<Option<CloudResult<PluginAssertionResponse>>>,
}

#[derive(Default)]
struct PluginAssertionState {
    cached: HashMap<String, CachedPluginAssertion>,
    in_flight: HashMap<String, InFlightPluginAssertion>,
    generation: u64,
}

impl PluginAssertionState {
    fn invalidate_all(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached.clear();
        self.in_flight.clear();
    }
}

struct SessionState {
    session_epoch: u64,
    active_session: Option<StoredCloudSession>,
    /// Epoch of a sign-out whose `store.clear()` failed on disk; retried only while the
    /// session remains signed out at this exact epoch so a subsequent sign-in is never wiped.
    pending_clear_epoch: Option<u64>,
    /// Account IDs whose persisted cloud content key failed to delete on sign-out, account
    /// deletion, device signing-key rotation, or account switch. Retried in the background and on
    /// flush/shutdown, and removed immediately if that account signs back in.
    pending_content_key_deletes: HashSet<String>,
    /// Monotonic generation for the active background pending-clear retry loop so newly failed
    /// cleanups can reset exponential backoff while superseding any older sleeping retry task.
    pending_clear_retry_generation: u64,
    entitlement_account_id: Option<String>,
    entitlement: CloudEntitlement,
    removed_from_account: bool,
}

struct PendingSignOutRevoke {
    id: u64,
    done_rx: watch::Receiver<bool>,
}

#[derive(Default)]
struct SignOutRevokeSlot {
    next_id: u64,
    pending: Option<PendingSignOutRevoke>,
}

pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;
pub type DeviceNameFn = Arc<dyn Fn() -> String + Send + Sync>;

/// Cloud account session coordinator shared across the desktop host.
///
/// Lock ordering invariant (mirrors `crosspaste-mobile` `CloudSession`):
/// `session_mutex` -> `token_mutex` -> `plugin_assertion_mutex`
/// (`token_mutex` and `plugin_assertion_mutex` NEVER acquire `session_mutex`).
pub struct CloudSession {
    app_info: AppInfo,
    client: Arc<dyn CloudAccountClient>,
    device_key: CloudDeviceKey,
    platform: String,
    store: Arc<dyn CloudSessionStore>,
    content_key_store: Arc<dyn CloudContentKeyStore>,
    device_name_fn: DeviceNameFn,
    clock_ms: ClockFn,
    session_mutex: AsyncMutex<SessionState>,
    token_mutex: AsyncMutex<TokenState>,
    plugin_assertion_mutex: AsyncMutex<PluginAssertionState>,
    sign_out_revoke_mutex: AsyncMutex<SignOutRevokeSlot>,
    sign_in_generation: AtomicU64,
    clock_offset_seconds: AtomicI64,
    persist_clear_retry_delay_ms: AtomicU64,
    snapshot_tx: watch::Sender<CloudSessionSnapshot>,
}

impl CloudSession {
    pub fn new(
        app_info: AppInfo,
        client: Arc<dyn CloudAccountClient>,
        device_key: CloudDeviceKey,
        store: Arc<dyn CloudSessionStore>,
        content_key_store: Arc<dyn CloudContentKeyStore>,
    ) -> Arc<Self> {
        Self::with_hooks_and_content_key_store(
            app_info,
            client,
            device_key,
            current_cloud_platform().to_owned(),
            store,
            content_key_store,
            Arc::new(crate::device::device_name),
            Arc::new(now_epoch_millis),
        )
    }

    pub fn with_hooks(
        app_info: AppInfo,
        client: Arc<dyn CloudAccountClient>,
        device_key: CloudDeviceKey,
        platform: String,
        store: Arc<dyn CloudSessionStore>,
        device_name_fn: DeviceNameFn,
        clock_ms: ClockFn,
    ) -> Arc<Self> {
        Self::with_hooks_and_content_key_store(
            app_info,
            client,
            device_key,
            platform,
            store,
            Arc::new(InMemoryCloudContentKeyStore::default()),
            device_name_fn,
            clock_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_hooks_and_content_key_store(
        app_info: AppInfo,
        client: Arc<dyn CloudAccountClient>,
        device_key: CloudDeviceKey,
        platform: String,
        store: Arc<dyn CloudSessionStore>,
        content_key_store: Arc<dyn CloudContentKeyStore>,
        device_name_fn: DeviceNameFn,
        clock_ms: ClockFn,
    ) -> Arc<Self> {
        // Check local signing-key regeneration synchronously at startup so an invalid stored
        // session never flashes SignedIn before background tasks run.
        let mut startup_clear_failed = false;
        let mut initial_pending_content_key_deletes = HashSet::new();
        let initial_stored = match store.load() {
            Some(stored) if stored.key_fingerprint != device_key.fingerprint() => {
                warn!(
                    "Device signing key changed since cloud sign-in; clearing local cloud session"
                );
                let stale_account = stored.account_id.trim();
                if !stale_account.is_empty() && !content_key_store.delete(stale_account) {
                    error!(
                        "Failed to delete stale cloud content key after device key rotation; scheduled retry"
                    );
                    initial_pending_content_key_deletes.insert(stale_account.to_owned());
                }
                if let Err(err) = store.clear() {
                    error!(
                        error = %err,
                        "Failed to clear stale cloud session after device key rotation"
                    );
                    startup_clear_failed = true;
                }
                None
            }
            other => other,
        };
        let initial_epoch = u64::from(initial_stored.is_some());
        let initial_pending_clear = startup_clear_failed.then_some(initial_epoch);
        let has_initial_pending_clear =
            initial_pending_clear.is_some() || !initial_pending_content_key_deletes.is_empty();
        let (initial_entitlement_account_id, initial_entitlement) = match initial_stored.as_ref() {
            Some(stored) => {
                let normalized = normalize_entitlements(&stored.entitlements);
                let entitlements_known = stored.entitlements_known || !normalized.is_empty();
                (
                    Some(stored.account_id.clone()),
                    CloudEntitlement {
                        entitlements: normalized,
                        entitlements_known,
                        ..CloudEntitlement::default()
                    },
                )
            }
            None => (None, CloudEntitlement::default()),
        };
        let initial_snapshot = CloudSessionSnapshot {
            state: session_state_from_stored(initial_stored.as_ref()),
            entitlement: initial_entitlement.clone(),
            removed_from_account: false,
        };
        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let session = Arc::new(Self {
            app_info,
            client,
            device_key,
            platform,
            store,
            content_key_store,
            device_name_fn,
            clock_ms,
            session_mutex: AsyncMutex::new(SessionState {
                session_epoch: initial_epoch,
                active_session: initial_stored,
                pending_clear_epoch: initial_pending_clear,
                pending_content_key_deletes: initial_pending_content_key_deletes,
                pending_clear_retry_generation: 0,
                entitlement_account_id: initial_entitlement_account_id,
                entitlement: initial_entitlement,
                removed_from_account: false,
            }),
            token_mutex: AsyncMutex::new(TokenState {
                cached: None,
                in_flight: None,
                generation: 0,
            }),
            plugin_assertion_mutex: AsyncMutex::new(PluginAssertionState::default()),
            sign_out_revoke_mutex: AsyncMutex::new(SignOutRevokeSlot::default()),
            sign_in_generation: AtomicU64::new(0),
            clock_offset_seconds: AtomicI64::new(0),
            persist_clear_retry_delay_ms: AtomicU64::new(DEFAULT_PERSIST_CLEAR_RETRY_DELAY_MS),
            snapshot_tx,
        });
        if has_initial_pending_clear && let Ok(mut session_guard) = session.session_mutex.try_lock()
        {
            session.spawn_pending_clear_retry_locked(&mut session_guard);
        }
        session
    }

    async fn current_active_session(&self) -> Option<(u64, StoredCloudSession)> {
        let guard = self.session_mutex.lock().await;
        guard
            .active_session
            .clone()
            .map(|session| (guard.session_epoch, session))
    }

    async fn current_pinned_session(&self) -> Option<PinnedSession> {
        self.current_active_session()
            .await
            .map(|(epoch, session)| PinnedSession {
                epoch,
                account_id: session.account_id,
                device_id: session.device_id,
            })
    }

    pub fn current_snapshot(&self) -> CloudSessionSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn app_info(&self) -> &AppInfo {
        &self.app_info
    }

    pub fn client_base_url(&self) -> &str {
        self.client.base_url()
    }

    pub fn current_account_id(&self) -> Option<String> {
        match &self.snapshot_tx.borrow().state {
            CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
            CloudSessionState::SignedOut => None,
        }
    }

    pub fn content_key_store(&self) -> &Arc<dyn CloudContentKeyStore> {
        &self.content_key_store
    }

    pub fn subscribe(&self) -> watch::Receiver<CloudSessionSnapshot> {
        self.snapshot_tx.subscribe()
    }

    pub async fn dismiss_removed_from_account(&self) {
        let mut session_guard = self.session_mutex.lock().await;
        if session_guard.removed_from_account {
            session_guard.removed_from_account = false;
            self.publish_locked(&session_guard);
        }
    }

    /// Invalidates any in-flight sign-in attempt so a late response cannot commit after the user
    /// backed out, closed the sign-in dialog, or started another attempt.
    pub fn cancel_pending_sign_in(&self) {
        self.sign_in_generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Synchronously reserves a monotonic non-zero sign-in attempt ID on the caller's thread
    /// before spawning a background `verify_email_code_with_attempt` worker. Any subsequent
    /// `cancel_pending_sign_in()` or newer `begin_sign_in_attempt()` invalidates this attempt even
    /// if the worker has not entered Rust yet.
    pub fn begin_sign_in_attempt(&self) -> u64 {
        let next = self
            .sign_in_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        if next == 0 {
            self.sign_in_generation
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1)
        } else {
            next
        }
    }

    /// Requests a 6-digit login code for `email`.
    pub async fn start_email_code(&self, email: &str) -> CloudResult<EmailCodeStartResponse> {
        let normalized = normalize_email(email);
        if !is_valid_email(&normalized) {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(
                "invalid email address".into(),
            )));
        }
        self.client
            .start_email_code(&EmailCodeStartRequest { email: normalized })
            .await
    }

    /// Verifies a 6-digit email login code, registers this device, caches the initial JWT, and
    /// spawns a background `GET /v1/account` fetch to hydrate identities and entitlement usage.
    pub async fn verify_email_code(
        self: &Arc<Self>,
        email: &str,
        challenge_id: &str,
        code: &str,
    ) -> CloudResult<()> {
        let sanitized_code = sanitize_email_code(code);
        if !is_valid_email_code(&sanitized_code) || challenge_id.trim().is_empty() {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(
                "invalid verification code".into(),
            )));
        }
        let attempt = self.begin_sign_in_attempt();
        self.verify_email_code_with_attempt(attempt, email, challenge_id, code)
            .await
    }

    /// Verifies a 6-digit email login code for a caller-reserved `attempt` ID obtained from
    /// [`Self::begin_sign_in_attempt`].
    pub async fn verify_email_code_with_attempt(
        self: &Arc<Self>,
        attempt: u64,
        email: &str,
        challenge_id: &str,
        code: &str,
    ) -> CloudResult<()> {
        if attempt == 0 || self.sign_in_generation.load(Ordering::Acquire) != attempt {
            return CloudResult::Failed(CloudFailure::stale_sign_in());
        }

        let normalized_email = normalize_email(email);
        let sanitized_code = sanitize_email_code(code);
        if !is_valid_email_code(&sanitized_code) || challenge_id.trim().is_empty() {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(
                "invalid verification code".into(),
            )));
        }

        let request = EmailCodeVerifyRequest {
            challenge_id: challenge_id.trim().to_owned(),
            code: sanitized_code,
            device: self.build_device_registration(),
        };

        // Serialize behind any in-flight sign-out DELETE so the server cannot reuse the same
        // device row only for the stale DELETE to revoke it immediately afterward.
        self.await_pending_sign_out_revoke().await;
        if self.sign_in_generation.load(Ordering::Acquire) != attempt {
            return CloudResult::Failed(CloudFailure::stale_sign_in());
        }

        let verified = match self.client.verify_email_code(&request).await {
            CloudResult::Ok(resp) => resp,
            CloudResult::Failed(f) => return CloudResult::Failed(f),
            CloudResult::SignedOut { .. } | CloudResult::ClockSkew { .. } => {
                return CloudResult::Failed(CloudFailure {
                    status: None,
                    code: Some("unexpected_response".to_owned()),
                    message: None,
                    retry_after_seconds: None,
                    ..CloudFailure::default()
                });
            }
        };

        self.complete_sign_in(
            attempt,
            SignInProvider::Email,
            verified,
            (!normalized_email.is_empty()).then_some(normalized_email),
        )
        .await
    }

    async fn complete_sign_in(
        self: &Arc<Self>,
        attempt: u64,
        provider: SignInProvider,
        verified: AuthSessionResponse,
        initial_email: Option<String>,
    ) -> CloudResult<()> {
        let key_fingerprint = self.device_key.fingerprint();
        let now_ms = (self.clock_ms)();
        let now_secs = now_ms / 1000;

        let committed_epoch = {
            let mut session_guard = self.session_mutex.lock().await;
            if self.sign_in_generation.load(Ordering::Acquire) != attempt {
                None
            } else {
                let stored = StoredCloudSession {
                    account_id: verified.account_id.clone(),
                    device_id: verified.device_id.clone(),
                    key_fingerprint,
                    provider,
                    email: initial_email,
                    entitlements: Vec::new(),
                    entitlements_known: false,
                    last_checked_at: now_ms,
                };
                if let Err(err) = self.store.save(stored.clone()) {
                    error!(error = %err, "Failed to persist cloud session; aborting sign-in");
                    return CloudResult::Failed(CloudFailure::session_persist_failed(err));
                }
                let next_epoch = session_guard.session_epoch.wrapping_add(1);
                let previous_account_id = session_guard
                    .active_session
                    .as_ref()
                    .map(|s| s.account_id.clone());
                session_guard.session_epoch = next_epoch;
                session_guard.active_session = Some(stored);
                session_guard.pending_clear_epoch = None;
                session_guard.removed_from_account = false;
                // Cancel any pending content-key deletion for the account now signing in so a
                // delayed retry from an earlier sign-out can never clobber its newly saved key.
                session_guard
                    .pending_content_key_deletes
                    .remove(verified.account_id.trim());
                if let Some(prev_id) = previous_account_id
                    && prev_id.trim() != verified.account_id.trim()
                    && !self.try_delete_content_key_locked(&mut session_guard, &prev_id)
                {
                    self.spawn_pending_clear_retry_locked(&mut session_guard);
                }
                session_guard.entitlement_account_id = Some(verified.account_id.clone());
                session_guard.entitlement = CloudEntitlement {
                    plan: verified.token.plan,
                    entitlement_ends_at: None,
                    entitlements: Vec::new(),
                    entitlements_known: false,
                    entitlement_resolved: true,
                    quota: verified.token.quota,
                    used_bytes: 0,
                };
                {
                    let mut token_guard = self.token_mutex.lock().await;
                    token_guard.generation = token_guard.generation.wrapping_add(1);
                    token_guard.in_flight = None;
                    token_guard.cached = Some(CachedAccessToken {
                        session_epoch: next_epoch,
                        account_id: verified.account_id.clone(),
                        device_id: verified.device_id.clone(),
                        token: verified.token.clone(),
                        issued_at_secs: now_secs,
                        expires_at_secs: now_secs.saturating_add(verified.token.expires_in.max(0)),
                    });
                }
                {
                    let mut assertion_guard = self.plugin_assertion_mutex.lock().await;
                    assertion_guard.invalidate_all();
                }
                self.publish_locked(&session_guard);
                Some(next_epoch)
            }
        };

        let Some(committed_epoch) = committed_epoch else {
            info!(
                provider = provider.wire_name(),
                "Discarded stale cloud sign-in response"
            );
            return CloudResult::Failed(CloudFailure::stale_sign_in());
        };

        // Hydrate full identities and usage/entitlement in the background without blocking login.
        let this = Arc::clone(self);
        let account_id = verified.account_id;
        let access_token = verified.token.access_token;
        tokio::spawn(async move {
            if let CloudResult::Ok(account) = this.client.get_account(&access_token).await {
                this.apply_fetched_account(committed_epoch, &account_id, &account)
                    .await;
            }
        });

        CloudResult::Ok(())
    }

    /// Clears the local session immediately and best-effort revokes this device on the server so
    /// its 5-device slot is freed right away. Returns `Err` if clearing persisted storage failed
    /// (in-memory state is still signed out and background persistence retry is scheduled).
    pub async fn sign_out(self: &Arc<Self>) -> Result<(), String> {
        self.sign_out_internal(true, false, None).await
    }

    async fn sign_out_internal(
        self: &Arc<Self>,
        revoke_on_server: bool,
        removed_from_account: bool,
        expected: Option<(u64, &str)>,
    ) -> Result<(), String> {
        let mut session_guard = self.session_mutex.lock().await;
        let stored = session_guard.active_session.clone();
        if let Some((expected_epoch, expected_device_id)) = expected
            && (session_guard.session_epoch != expected_epoch
                || stored.as_ref().map(|s| s.device_id.as_str()) != Some(expected_device_id))
        {
            return Ok(());
        }

        let current_epoch = session_guard.session_epoch;
        let now_secs = (self.clock_ms)() / 1000;
        let reusable_token = {
            let mut token_guard = self.token_mutex.lock().await;
            let reusable = stored.as_ref().and_then(|session| {
                token_guard
                    .cached
                    .as_ref()
                    .filter(|c| {
                        c.session_epoch == current_epoch
                            && c.account_id == session.account_id
                            && c.device_id == session.device_id
                            && c.is_unexpired_at(now_secs)
                    })
                    .map(|c| c.token.access_token.clone())
            });
            token_guard.generation = token_guard.generation.wrapping_add(1);
            token_guard.cached = None;
            token_guard.in_flight = None;
            reusable
        };
        {
            let mut assertion_guard = self.plugin_assertion_mutex.lock().await;
            assertion_guard.invalidate_all();
        }

        if let Some(session) = stored {
            let signed_out_account_id = session.account_id.clone();
            if revoke_on_server {
                let mut revoke_slot = self.sign_out_revoke_mutex.lock().await;
                let prev_rx = revoke_slot.pending.as_ref().map(|p| p.done_rx.clone());
                let revoke_id = revoke_slot.next_id.wrapping_add(1);
                revoke_slot.next_id = revoke_id;
                let (done_tx, done_rx) = watch::channel(false);
                revoke_slot.pending = Some(PendingSignOutRevoke {
                    id: revoke_id,
                    done_rx,
                });
                let this = Arc::clone(self);
                tokio::spawn(async move {
                    if let Some(mut prev) = prev_rx {
                        let _ = prev.wait_for(|done| *done).await;
                    }
                    this.revoke_on_server_best_effort(&session, reusable_token.as_deref())
                        .await;
                    {
                        let mut slot = this.sign_out_revoke_mutex.lock().await;
                        if slot.pending.as_ref().is_some_and(|p| p.id == revoke_id) {
                            slot.pending = None;
                        }
                    }
                    let _ = done_tx.send(true);
                });
            }
            self.sign_in_generation.fetch_add(1, Ordering::AcqRel);
            let cleared_epoch = session_guard.session_epoch.wrapping_add(1);
            session_guard.session_epoch = cleared_epoch;
            session_guard.active_session = None;
            session_guard.entitlement_account_id = None;
            session_guard.entitlement = CloudEntitlement::default();
            session_guard.removed_from_account = removed_from_account;
            let key_deleted =
                self.try_delete_content_key_locked(&mut session_guard, &signed_out_account_id);
            let session_clear_err = match self.store.clear() {
                Ok(()) => {
                    session_guard.pending_clear_epoch = None;
                    None
                }
                Err(err) => {
                    error!(
                        error = %err,
                        "Failed to clear persisted cloud session; local session cleared in memory and scheduled retry"
                    );
                    session_guard.pending_clear_epoch = Some(cleared_epoch);
                    Some(err)
                }
            };
            let clear_result = match (session_clear_err, key_deleted) {
                (Some(err), _) => Err(err),
                (None, false) => Err("failed to delete persisted cloud content key".to_owned()),
                (None, true) => Ok(()),
            };
            if clear_result.is_err() {
                self.spawn_pending_clear_retry_locked(&mut session_guard);
            }
            self.publish_locked(&session_guard);
            clear_result
        } else if session_guard.pending_clear_epoch.is_some()
            || !session_guard.pending_content_key_deletes.is_empty()
        {
            let result = self.flush_pending_clears_locked(&mut session_guard);
            if result.is_err() {
                self.spawn_pending_clear_retry_locked(&mut session_guard);
            }
            result
        } else {
            Ok(())
        }
    }

    fn try_delete_content_key_locked(
        &self,
        session_guard: &mut SessionState,
        account_id: &str,
    ) -> bool {
        let normalized = account_id.trim();
        if normalized.is_empty() {
            return true;
        }
        if self.content_key_store.delete(normalized) {
            session_guard.pending_content_key_deletes.remove(normalized);
            true
        } else {
            error!("Failed to delete persisted cloud content key; scheduled retry");
            session_guard
                .pending_content_key_deletes
                .insert(normalized.to_owned());
            false
        }
    }

    fn spawn_pending_clear_retry_locked(self: &Arc<Self>, session_guard: &mut SessionState) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let generation = session_guard.pending_clear_retry_generation.wrapping_add(1);
        session_guard.pending_clear_retry_generation = generation;
        let weak = Arc::downgrade(self);
        let base_delay_ms = self
            .persist_clear_retry_delay_ms
            .load(Ordering::Relaxed)
            .max(1);
        handle.spawn(async move {
            let base_delay = Duration::from_millis(base_delay_ms);
            let max_delay = std::cmp::max(
                base_delay.saturating_mul(16),
                Duration::from_secs(MAX_PERSIST_CLEAR_RETRY_DELAY_SECS),
            );
            let mut delay = base_delay;
            loop {
                tokio::time::sleep(delay).await;
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if !this
                    .try_flush_pending_clear_for_generation(generation)
                    .await
                {
                    return;
                }
                delay = std::cmp::min(delay.saturating_mul(2), max_delay);
            }
        });
    }

    /// Retries any pending `store.clear()` and failed content-key deletions while holding
    /// `session_mutex`. Returns `Ok(())` once nothing remains pending.
    fn flush_pending_clears_locked(&self, session_guard: &mut SessionState) -> Result<(), String> {
        let mut first_error: Option<String> = None;

        if let Some(pending_epoch) = session_guard.pending_clear_epoch {
            if session_guard.active_session.is_some()
                || session_guard.session_epoch != pending_epoch
            {
                session_guard.pending_clear_epoch = None;
            } else {
                match self.store.clear() {
                    Ok(()) => {
                        info!("Cleared persisted cloud session after storage recovered");
                        session_guard.pending_clear_epoch = None;
                    }
                    Err(err) => {
                        warn!(
                            error = %err,
                            "Retry to clear persisted cloud session failed; will retry later"
                        );
                        first_error = Some(err);
                    }
                }
            }
        }

        if !session_guard.pending_content_key_deletes.is_empty() {
            let active_account = session_guard
                .active_session
                .as_ref()
                .map(|s| s.account_id.trim().to_owned());
            let candidates: Vec<String> = session_guard
                .pending_content_key_deletes
                .iter()
                .cloned()
                .collect();
            for account_id in candidates {
                // Never delete the currently signed-in account's content key (e.g. after
                // re-signing into the same account before the retry fires).
                if active_account.as_deref() == Some(account_id.as_str()) {
                    session_guard
                        .pending_content_key_deletes
                        .remove(&account_id);
                    continue;
                }
                if self.content_key_store.delete(&account_id) {
                    info!("Deleted persisted cloud content key after storage recovered");
                    session_guard
                        .pending_content_key_deletes
                        .remove(&account_id);
                } else {
                    warn!("Retry to delete persisted cloud content key failed; will retry later");
                    if first_error.is_none() {
                        first_error =
                            Some("failed to delete persisted cloud content key".to_owned());
                    }
                }
            }
        }

        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn try_flush_pending_clear_for_generation(&self, generation: u64) -> bool {
        let mut session_guard = self.session_mutex.lock().await;
        if session_guard.pending_clear_retry_generation != generation {
            return false;
        }
        self.flush_pending_clears_locked(&mut session_guard)
            .is_err()
    }

    async fn try_flush_pending_clear(self: &Arc<Self>) -> bool {
        let mut session_guard = self.session_mutex.lock().await;
        if session_guard.pending_clear_epoch.is_none()
            && session_guard.pending_content_key_deletes.is_empty()
        {
            return false;
        }
        let still_pending = self
            .flush_pending_clears_locked(&mut session_guard)
            .is_err();
        if still_pending {
            self.spawn_pending_clear_retry_locked(&mut session_guard);
        }
        still_pending
    }

    /// Best-effort synchronous flush called during host shutdown to clear any pending sign-out
    /// or content-key deletions if local storage recovered before the next retry tick.
    pub fn try_flush_pending_clear_now(&self) {
        if let Ok(mut session_guard) = self.session_mutex.try_lock()
            && (session_guard.pending_clear_epoch.is_some()
                || !session_guard.pending_content_key_deletes.is_empty())
        {
            let _ = self.flush_pending_clears_locked(&mut session_guard);
        }
    }

    async fn await_pending_sign_out_revoke(&self) {
        loop {
            let pending = {
                let slot = self.sign_out_revoke_mutex.lock().await;
                slot.pending.as_ref().map(|p| (p.id, p.done_rx.clone()))
            };
            let Some((id, mut done_rx)) = pending else {
                return;
            };
            if done_rx.wait_for(|done| *done).await.is_err() {
                let mut slot = self.sign_out_revoke_mutex.lock().await;
                if slot.pending.as_ref().is_some_and(|p| p.id == id) {
                    slot.pending = None;
                }
                continue;
            }
            let slot = self.sign_out_revoke_mutex.lock().await;
            if slot.pending.as_ref().is_none_or(|p| p.id == id) {
                return;
            }
        }
    }

    /// Checks whether the signing key was rotated and runs the 24h session verification if due.
    pub async fn check_if_due(self: &Arc<Self>) {
        let _ = self.try_flush_pending_clear().await;
        self.sign_out_if_key_changed().await;
        let Some((epoch, session)) = self.current_active_session().await else {
            return;
        };
        let entitlements_known = {
            let guard = self.session_mutex.lock().await;
            guard.entitlement_account_id.as_deref() == Some(session.account_id.as_str())
                && guard.entitlement.entitlements_known
        };
        let now_ms = (self.clock_ms)();
        let since_last_check = now_ms - session.last_checked_at;
        // Negative delta means wall clock moved backward: verify instead of deferring indefinitely.
        let check_due = !(0..CHECK_INTERVAL_MS).contains(&since_last_check);
        if !check_due && entitlements_known {
            return;
        }
        let pinned = PinnedSession {
            epoch,
            account_id: session.account_id,
            device_id: session.device_id,
        };
        if check_due {
            if let CloudResult::Ok(token) = self
                .get_valid_access_token_for(true, true, Some(&pinned))
                .await
                && let CloudResult::Ok(account) = self.client.get_account(&token.access_token).await
            {
                self.apply_fetched_account(pinned.epoch, &pinned.account_id, &account)
                    .await;
            }
        } else {
            // Legacy session (or failed post-login fetch) within the 24h window: hydrate
            // `/v1/account` right away so product entitlements are known without waiting 24h.
            let _ = self.refresh_account().await;
        }
    }

    /// Returns a short-lived, plugin-scoped `accountAssertion` JWT minted by
    /// `POST /v1/account/plugin-assertion`, caching it briefly in memory and coalescing
    /// concurrent requests per `(session_epoch, plugin_id)`.
    ///
    /// CrossPaste's primary session `accessToken` is used strictly to call `crosspaste-cloud`
    /// and is never returned to the caller.
    pub async fn get_plugin_account_assertion(
        self: &Arc<Self>,
        plugin_id: &str,
    ) -> CloudResult<PluginAssertionResponse> {
        let plugin_id = plugin_id.trim();
        if plugin_id.is_empty() {
            return CloudResult::Failed(CloudFailure::invalid_request(Some(
                "pluginId must not be empty".into(),
            )));
        }

        self.sign_out_if_key_changed().await;
        let Some((epoch, session)) = self.current_active_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        let now_secs = (self.clock_ms)() / 1000;

        let wait_or_start = {
            let mut assertion_guard = self.plugin_assertion_mutex.lock().await;
            if let Some(cached) = assertion_guard.cached.get(plugin_id)
                && cached.session_epoch == epoch
                && cached.account_id == session.account_id
                && cached.device_id == session.device_id
                && cached.is_fresh_at(now_secs)
            {
                return CloudResult::Ok(cached.assertion.clone());
            }

            if let Some(in_flight) = assertion_guard.in_flight.get(plugin_id)
                && in_flight.session_epoch == epoch
                && in_flight.device_id == session.device_id
            {
                PluginAssertionWaitOrStart::Join(in_flight.rx.clone())
            } else {
                let generation = assertion_guard.generation.wrapping_add(1);
                assertion_guard.generation = generation;
                let (tx, rx) = watch::channel(None);
                assertion_guard.in_flight.insert(
                    plugin_id.to_owned(),
                    InFlightPluginAssertion {
                        session_epoch: epoch,
                        device_id: session.device_id.clone(),
                        generation,
                        rx: rx.clone(),
                    },
                );
                PluginAssertionWaitOrStart::Start { generation, tx, rx }
            }
        };

        match wait_or_start {
            PluginAssertionWaitOrStart::Join(mut rx) => {
                wait_for_plugin_assertion_result(&mut rx).await
            }
            PluginAssertionWaitOrStart::Start {
                generation,
                tx,
                mut rx,
            } => {
                let this = Arc::clone(self);
                let plugin_id_owned = plugin_id.to_owned();
                let pinned = PinnedSession {
                    epoch,
                    account_id: session.account_id,
                    device_id: session.device_id,
                };
                tokio::spawn(async move {
                    let result = this
                        .execute_plugin_assertion_fetch(pinned, plugin_id_owned.clone(), generation)
                        .await;
                    {
                        let mut assertion_guard = this.plugin_assertion_mutex.lock().await;
                        let matches_gen = assertion_guard
                            .in_flight
                            .get(&plugin_id_owned)
                            .is_some_and(|f| f.generation == generation);
                        if matches_gen {
                            assertion_guard.in_flight.remove(&plugin_id_owned);
                        }
                    }
                    let _ = tx.send(Some(result));
                });
                wait_for_plugin_assertion_result(&mut rx).await
            }
        }
    }

    async fn execute_plugin_assertion_fetch(
        self: &Arc<Self>,
        pinned: PinnedSession,
        plugin_id: String,
        generation: u64,
    ) -> CloudResult<PluginAssertionResponse> {
        let request = PluginAssertionRequest {
            plugin_id: plugin_id.clone(),
        };
        let fetched = self
            .with_access_token_pinned(&pinned, true, |access_token| {
                let client = Arc::clone(&self.client);
                let request = request.clone();
                async move { client.issue_plugin_assertion(&access_token, &request).await }
            })
            .await;

        let resp = match fetched {
            CloudResult::Ok(resp) => resp,
            other => return other,
        };

        if resp.plugin_id != plugin_id
            || resp.email.trim().is_empty()
            || resp.account_assertion.trim().is_empty()
            || resp.expires_at <= 0
        {
            return CloudResult::Failed(CloudFailure {
                status: Some(200),
                code: Some("bad_response".to_owned()),
                message: Some("invalid plugin assertion response payload".to_owned()),
                retry_after_seconds: None,
                ..CloudFailure::default()
            });
        }

        let bounded_ttl = resp.expires_in.clamp(0, PLUGIN_ASSERTION_MAX_TTL_SECONDS);
        let now_secs = (self.clock_ms)() / 1000;
        let session_guard = self.session_mutex.lock().await;
        let still_active = session_guard
            .active_session
            .as_ref()
            .is_some_and(|s| pinned.matches(session_guard.session_epoch, s));
        if !still_active {
            return CloudResult::SignedOut {
                code: "session_changed".into(),
            };
        }
        if bounded_ttl > 0 {
            let mut assertion_guard = self.plugin_assertion_mutex.lock().await;
            let in_flight_matches = assertion_guard
                .in_flight
                .get(&plugin_id)
                .is_some_and(|f| f.generation == generation);
            if in_flight_matches {
                if assertion_guard.cached.len() >= MAX_CACHED_PLUGIN_ASSERTIONS
                    && !assertion_guard.cached.contains_key(&plugin_id)
                {
                    assertion_guard.cached.clear();
                }
                assertion_guard.cached.insert(
                    plugin_id,
                    CachedPluginAssertion {
                        session_epoch: pinned.epoch,
                        account_id: pinned.account_id,
                        device_id: pinned.device_id,
                        assertion: resp.clone(),
                        issued_at_secs: now_secs,
                        local_expires_at_secs: now_secs.saturating_add(bounded_ttl),
                    },
                );
            }
        }
        drop(session_guard);

        CloudResult::Ok(resp)
    }

    /// Forces a fresh `POST /v1/auth/device-token` exchange (e.g., on external plan-change signal).
    pub async fn force_refresh_access_token(self: &Arc<Self>) -> CloudResult<AccessToken> {
        self.get_valid_access_token(true, true).await
    }

    /// Re-reads `/v1/account` and updates cached email + cloud entitlement.
    pub async fn refresh_account(self: &Arc<Self>) -> CloudResult<CloudAccount> {
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        let result = self
            .with_access_token_pinned(&pinned, true, |token| {
                let client = Arc::clone(&self.client);
                async move { client.get_account(&token).await }
            })
            .await;
        if let CloudResult::Ok(ref account) = result {
            self.apply_fetched_account(pinned.epoch, &pinned.account_id, account)
                .await;
        }
        result
    }

    /// Loads the active account's AES-256-GCM content key from [`CloudContentKeyStore`]; if
    /// missing, corrupt, unreadable, or mismatched with `expected_key_id`, fetches a fresh copy
    /// from `GET /v1/account/content-key` and persists it best-effort without blocking on storage
    /// errors.
    pub async fn get_content_key(
        self: &Arc<Self>,
        expected_key_id: Option<&str>,
    ) -> CloudResult<CloudContentKey> {
        self.sign_out_if_key_changed().await;
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };

        if let Some(cached) = self.content_key_store.load(&pinned.account_id)
            && cached.is_valid()
            && expected_key_id.is_none_or(|want| cached.key_id == want)
        {
            return CloudResult::Ok(cached);
        }

        let fetched = self
            .with_access_token_pinned(&pinned, true, |token| {
                let client = Arc::clone(&self.client);
                async move { client.get_content_key(&token).await }
            })
            .await;
        let response = match fetched {
            CloudResult::Ok(resp) => resp,
            CloudResult::SignedOut { code } => return CloudResult::SignedOut { code },
            CloudResult::ClockSkew { server_time } => {
                return CloudResult::ClockSkew { server_time };
            }
            CloudResult::Failed(failure) => return CloudResult::Failed(failure),
        };

        let Some(content_key) = CloudContentKey::from_response(&response) else {
            error!(
                key_id = %response.key_id,
                algorithm = %response.algorithm,
                "Server returned invalid cloud content key payload"
            );
            return CloudResult::Failed(CloudFailure {
                status: Some(200),
                code: Some("bad_response".to_owned()),
                message: Some("invalid cloud content key payload".to_owned()),
                retry_after_seconds: None,
                ..CloudFailure::default()
            });
        };

        // Re-check pinned session epoch under `session_mutex` so a racing sign-out / account
        // deletion never has its erased key written back to disk by an in-flight fetch.
        {
            let mut session_guard = self.session_mutex.lock().await;
            let still_same_session = session_guard
                .active_session
                .as_ref()
                .is_some_and(|s| pinned.matches(session_guard.session_epoch, s));
            if !still_same_session {
                return CloudResult::SignedOut {
                    code: "no_session".into(),
                };
            }
            session_guard
                .pending_content_key_deletes
                .remove(pinned.account_id.trim());
            if !self
                .content_key_store
                .save(&pinned.account_id, &content_key)
            {
                error!(
                    key_id = %content_key.key_id,
                    "Failed to persist cloud content key; continuing with in-memory key"
                );
            }
        }

        // Still persist the valid active key returned by the server for subsequent operations,
        // but reject the caller's request explicitly when the server's key ID does not match the
        // requested `expected_key_id` (e.g. decrypting an older item after key rotation).
        if let Some(want) = expected_key_id
            && content_key.key_id != want
        {
            warn!(
                expected_key_id = %want,
                actual_key_id = %content_key.key_id,
                "Server returned a different cloud content key ID than requested"
            );
            return CloudResult::Failed(CloudFailure::content_key_id_mismatch(
                want,
                &content_key.key_id,
            ));
        }

        CloudResult::Ok(content_key)
    }

    /// Re-reads `/v1/devices` for the current account.
    pub async fn refresh_devices(self: &Arc<Self>) -> CloudResult<CloudDeviceList> {
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        self.with_access_token_pinned(&pinned, true, |token| {
            let client = Arc::clone(&self.client);
            async move { client.get_devices(&token).await }
        })
        .await
    }

    /// Removes a device from the account on the server; HTTP 404 counts as already gone.
    pub async fn remove_device(self: &Arc<Self>, device_id: &str) -> CloudResult<()> {
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        let target_id = device_id.to_owned();
        let removed = self
            .with_access_token_pinned(&pinned, true, |token| {
                let client = Arc::clone(&self.client);
                let target_id = target_id.clone();
                async move { client.remove_device(&token, &target_id).await }
            })
            .await;
        let gone = matches!(removed, CloudResult::Ok(()))
            || matches!(
                removed,
                CloudResult::Failed(CloudFailure {
                    status: Some(404),
                    ..
                })
            );
        if !gone {
            return removed;
        }
        if device_id == pinned.device_id {
            let _ = self
                .sign_out_internal(false, false, Some((pinned.epoch, &pinned.device_id)))
                .await;
        }
        CloudResult::Ok(())
    }

    /// Deletes the account on the server, then signs out locally. Only an explicit 2xx or
    /// HTTP 404 response from `DELETE /v1/account` counts as confirmed deletion; terminal
    /// `device-token` revocations (`device_revoked`) preserve the removed-from-account notice
    /// and propagate `SignedOut` so the UI never falsely claims deletion succeeded.
    pub async fn delete_account(self: &Arc<Self>) -> CloudResult<()> {
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        let deleted = self
            .with_access_token_pinned(&pinned, true, |token| {
                let client = Arc::clone(&self.client);
                async move { client.delete_account(&token).await }
            })
            .await;
        match deleted {
            CloudResult::Ok(())
            | CloudResult::Failed(CloudFailure {
                status: Some(404), ..
            }) => {}
            other => return other,
        }
        let _ = self
            .sign_out_internal(false, false, Some((pinned.epoch, &pinned.device_id)))
            .await;
        // Clear any notice raised by a concurrent session check for this same session while
        // DELETE /v1/account was in flight.
        {
            let mut session_guard = self.session_mutex.lock().await;
            if session_guard.active_session.is_none()
                && session_guard.session_epoch == pinned.epoch.wrapping_add(1)
                && session_guard.removed_from_account
            {
                session_guard.removed_from_account = false;
                self.publish_locked(&session_guard);
            }
        }
        CloudResult::Ok(())
    }

    /// Runs an authenticated request with the current session's cached JWT (pinned to the
    /// originating session epoch), retrying once on HTTP 401 after a forced single-flight refresh.
    pub async fn with_access_token<T, F, Fut>(self: &Arc<Self>, op: F) -> CloudResult<T>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = CloudResult<T>>,
    {
        let Some(pinned) = self.current_pinned_session().await else {
            return CloudResult::SignedOut {
                code: "no_session".into(),
            };
        };
        self.with_access_token_pinned(&pinned, true, op).await
    }

    /// Runs an authenticated request with cached JWT pinned to `pinned`, retrying once on HTTP
    /// 401 after a forced token refresh for that same originating session.
    async fn with_access_token_pinned<T, F, Fut>(
        self: &Arc<Self>,
        pinned: &PinnedSession,
        notice_on_removal: bool,
        mut op: F,
    ) -> CloudResult<T>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = CloudResult<T>>,
    {
        let first_token = match self
            .get_valid_access_token_for(false, notice_on_removal, Some(pinned))
            .await
        {
            CloudResult::Ok(tok) => tok,
            CloudResult::SignedOut { code } => return CloudResult::SignedOut { code },
            CloudResult::ClockSkew { server_time } => {
                return CloudResult::ClockSkew { server_time };
            }
            CloudResult::Failed(f) => return CloudResult::Failed(f),
        };

        let first_result = op(first_token.access_token).await;
        if !matches!(
            first_result,
            CloudResult::Failed(CloudFailure {
                status: Some(401),
                ..
            })
        ) {
            return first_result;
        }

        let refreshed = match self
            .get_valid_access_token_for(true, notice_on_removal, Some(pinned))
            .await
        {
            CloudResult::Ok(tok) => tok,
            CloudResult::SignedOut { code } => return CloudResult::SignedOut { code },
            CloudResult::ClockSkew { server_time } => {
                return CloudResult::ClockSkew { server_time };
            }
            CloudResult::Failed(f) => return CloudResult::Failed(f),
        };

        if !self
            .current_active_session()
            .await
            .is_some_and(|(epoch, session)| pinned.matches(epoch, &session))
        {
            return CloudResult::SignedOut {
                code: "session_changed".into(),
            };
        }

        op(refreshed.access_token).await
    }

    /// Returns a fresh cached JWT or coalesces concurrent callers onto a single in-flight
    /// `POST /v1/auth/device-token` request.
    pub async fn get_valid_access_token(
        self: &Arc<Self>,
        force_refresh: bool,
        notice_on_removal: bool,
    ) -> CloudResult<AccessToken> {
        self.get_valid_access_token_for(force_refresh, notice_on_removal, None)
            .await
    }

    async fn get_valid_access_token_for(
        self: &Arc<Self>,
        force_refresh: bool,
        notice_on_removal: bool,
        expected: Option<&PinnedSession>,
    ) -> CloudResult<AccessToken> {
        loop {
            self.sign_out_if_key_changed().await;
            let Some((epoch, session)) = self.current_active_session().await else {
                return CloudResult::SignedOut {
                    code: if expected.is_some() {
                        "session_changed".into()
                    } else {
                        "no_session".into()
                    },
                };
            };
            if let Some(exp) = expected
                && !exp.matches(epoch, &session)
            {
                return CloudResult::SignedOut {
                    code: "session_changed".into(),
                };
            }

            let now_secs = (self.clock_ms)() / 1000;
            let wait_or_start = {
                let mut token_guard = self.token_mutex.lock().await;
                if !force_refresh
                    && let Some(ref cached) = token_guard.cached
                    && cached.session_epoch == epoch
                    && cached.account_id == session.account_id
                    && cached.device_id == session.device_id
                    && cached.is_fresh_at(now_secs)
                {
                    return CloudResult::Ok(cached.token.clone());
                }

                if let Some(ref in_flight) = token_guard.in_flight
                    && in_flight.session_epoch == epoch
                    && in_flight.device_id == session.device_id
                {
                    if !force_refresh || !in_flight.network_request_started {
                        // Safe to share this in-flight refresh.
                        WaitOrStart::Join(in_flight.rx.clone())
                    } else {
                        // A previous refresh already hit the network before this force_refresh;
                        // wait for it to finish, then re-evaluate to issue a fresh call.
                        WaitOrStart::AwaitThenRetry(in_flight.rx.clone())
                    }
                } else {
                    let generation = token_guard.generation.wrapping_add(1);
                    token_guard.generation = generation;
                    let (tx, rx) = watch::channel(None);
                    token_guard.in_flight = Some(InFlightTokenRefresh {
                        session_epoch: epoch,
                        device_id: session.device_id.clone(),
                        generation,
                        rx: rx.clone(),
                        network_request_started: false,
                    });
                    WaitOrStart::Start { generation, tx, rx }
                }
            };

            match wait_or_start {
                WaitOrStart::Join(mut rx) => {
                    return wait_for_refresh_result(&mut rx).await;
                }
                WaitOrStart::AwaitThenRetry(mut rx) => {
                    if let CloudResult::SignedOut { code } = wait_for_refresh_result(&mut rx).await
                    {
                        return CloudResult::SignedOut { code };
                    }
                    continue;
                }
                WaitOrStart::Start {
                    generation,
                    tx,
                    mut rx,
                } => {
                    let this = Arc::clone(self);
                    let session_clone = session.clone();
                    tokio::spawn(async move {
                        let result = this
                            .execute_device_token_refresh(
                                session_clone,
                                epoch,
                                generation,
                                notice_on_removal,
                            )
                            .await;
                        {
                            let mut token_guard = this.token_mutex.lock().await;
                            if token_guard
                                .in_flight
                                .as_ref()
                                .is_some_and(|f| f.generation == generation)
                            {
                                token_guard.in_flight = None;
                            }
                        }
                        let _ = tx.send(Some(result));
                    });
                    return wait_for_refresh_result(&mut rx).await;
                }
            }
        }
    }

    async fn execute_device_token_refresh(
        self: &Arc<Self>,
        session: StoredCloudSession,
        session_epoch: u64,
        generation: u64,
        notice_on_removal: bool,
    ) -> CloudResult<AccessToken> {
        {
            let mut token_guard = self.token_mutex.lock().await;
            if let Some(ref mut in_flight) = token_guard.in_flight
                && in_flight.generation == generation
            {
                in_flight.network_request_started = true;
            }
        }

        let mut result = self.post_device_token(&session).await;
        if let CloudResult::ClockSkew { server_time } = result {
            let offset = server_time - ((self.clock_ms)() / 1000);
            self.clock_offset_seconds.store(offset, Ordering::Relaxed);
            result = self.post_device_token(&session).await;
        }

        match result {
            CloudResult::Ok(ref token) => {
                let now_ms = (self.clock_ms)();
                let now_secs = now_ms / 1000;
                let mut session_guard = self.session_mutex.lock().await;
                let still_active = session_guard.active_session.clone().filter(|s| {
                    session_guard.session_epoch == session_epoch
                        && s.account_id == session.account_id
                        && s.device_id == session.device_id
                });
                if let Some(mut active) = still_active {
                    active.last_checked_at = now_ms;
                    if let Err(err) = self.store.save(active.clone()) {
                        warn!(
                            error = %err,
                            "Failed to persist updated cloud session check timestamp"
                        );
                    }
                    session_guard.active_session = Some(active);

                    let previous = if session_guard.entitlement_account_id.as_deref()
                        == Some(session.account_id.as_str())
                    {
                        session_guard.entitlement.clone()
                    } else {
                        CloudEntitlement::default()
                    };
                    let preserved_ends_at = if token.plan == previous.plan
                        && token.plan != CloudPlan::None
                        && token.plan != CloudPlan::CloudLifetime
                    {
                        previous.entitlement_ends_at
                    } else {
                        None
                    };
                    session_guard.entitlement_account_id = Some(session.account_id.clone());
                    session_guard.entitlement = CloudEntitlement {
                        plan: token.plan,
                        entitlement_ends_at: preserved_ends_at,
                        entitlements: previous.entitlements,
                        entitlements_known: previous.entitlements_known,
                        entitlement_resolved: true,
                        quota: token.quota,
                        used_bytes: previous.used_bytes,
                    };

                    {
                        let mut token_guard = self.token_mutex.lock().await;
                        if token_guard.generation == generation {
                            token_guard.cached = Some(CachedAccessToken {
                                session_epoch,
                                account_id: session.account_id.clone(),
                                device_id: session.device_id.clone(),
                                token: token.clone(),
                                issued_at_secs: now_secs,
                                expires_at_secs: now_secs.saturating_add(token.expires_in.max(0)),
                            });
                        }
                    }
                    self.publish_locked(&session_guard);
                }
            }
            CloudResult::SignedOut { ref code } => {
                warn!(
                    code = %code,
                    "Cloud device is no longer on the account; signing out locally"
                );
                let _ = self
                    .sign_out_internal(
                        false,
                        notice_on_removal,
                        Some((session_epoch, &session.device_id)),
                    )
                    .await;
            }
            CloudResult::ClockSkew { .. } => {
                error!("device-token still reported clock_skew after retrying with server time");
            }
            CloudResult::Failed(ref failure) => {
                error!(
                    status = ?failure.status,
                    code = ?failure.code,
                    "device-token refresh failed"
                );
            }
        }

        result
    }

    async fn revoke_on_server_best_effort(
        &self,
        session: &StoredCloudSession,
        reusable_access_token: Option<&str>,
    ) {
        if let Some(access_token) = reusable_access_token {
            let first = self
                .client
                .remove_device(access_token, &session.device_id)
                .await;
            if !matches!(
                first,
                CloudResult::Failed(CloudFailure {
                    status: Some(401),
                    ..
                })
            ) {
                if let CloudResult::Failed(ref f) = first
                    && f.status != Some(404)
                {
                    warn!(
                        status = ?f.status,
                        code = ?f.code,
                        "Best-effort device revoke on sign-out failed"
                    );
                }
                return;
            }
        }

        let mut token_result = self.post_device_token(session).await;
        if let CloudResult::ClockSkew { server_time } = token_result {
            let offset = server_time - ((self.clock_ms)() / 1000);
            self.clock_offset_seconds.store(offset, Ordering::Relaxed);
            token_result = self.post_device_token(session).await;
        }
        let CloudResult::Ok(token) = token_result else {
            return;
        };
        let result = self
            .client
            .remove_device(&token.access_token, &session.device_id)
            .await;
        if let CloudResult::Failed(ref f) = result
            && f.status != Some(404)
        {
            warn!(
                status = ?f.status,
                code = ?f.code,
                "Best-effort device revoke on sign-out failed"
            );
        }
    }

    async fn post_device_token(&self, session: &StoredCloudSession) -> CloudResult<AccessToken> {
        let timestamp = ((self.clock_ms)() / 1000)
            .saturating_add(self.clock_offset_seconds.load(Ordering::Relaxed));
        let nonce = CloudDeviceKey::random_nonce();
        let signature = self
            .device_key
            .sign_proof(&session.device_id, timestamp, &nonce);
        self.client
            .device_token(&DeviceTokenRequest {
                device_id: session.device_id.clone(),
                timestamp,
                nonce,
                signature,
            })
            .await
    }

    async fn apply_fetched_account(
        &self,
        expected_epoch: u64,
        account_id: &str,
        account: &CloudAccount,
    ) {
        let mut session_guard = self.session_mutex.lock().await;
        let Some(mut session) = session_guard.active_session.clone().filter(|s| {
            session_guard.session_epoch == expected_epoch && s.account_id == account_id
        }) else {
            return;
        };
        let updated_email = account
            .display_email(session.provider)
            .or(session.email.clone());
        let normalized_entitlements = normalize_entitlements(&account.entitlements);
        if updated_email != session.email
            || normalized_entitlements != session.entitlements
            || !session.entitlements_known
        {
            session.email = updated_email;
            session.entitlements = normalized_entitlements.clone();
            session.entitlements_known = true;
            if let Err(err) = self.store.save(session.clone()) {
                warn!(error = %err, "Failed to persist updated cloud account metadata");
            }
            session_guard.active_session = Some(session);
        }
        session_guard.entitlement_account_id = Some(account_id.to_owned());
        session_guard.entitlement = CloudEntitlement {
            plan: account.plan,
            entitlement_ends_at: account.entitlement_ends_at,
            entitlements: normalized_entitlements,
            entitlements_known: true,
            entitlement_resolved: true,
            quota: account.quota,
            used_bytes: account.used_bytes,
        };
        {
            let mut token_guard = self.token_mutex.lock().await;
            if let Some(ref cached) = token_guard.cached
                && cached.session_epoch == expected_epoch
                && cached.account_id == account_id
                && (cached.token.plan != account.plan || cached.token.quota != account.quota)
            {
                token_guard.cached = None;
            }
        }
        self.publish_locked(&session_guard);
    }

    async fn sign_out_if_key_changed(self: &Arc<Self>) {
        let mut session_guard = self.session_mutex.lock().await;
        let Some(ref session) = session_guard.active_session else {
            return;
        };
        if self.device_key.fingerprint() != session.key_fingerprint {
            let rotated_account_id = session.account_id.clone();
            warn!("Device signing key changed since cloud sign-in; clearing local cloud session");
            {
                let mut token_guard = self.token_mutex.lock().await;
                token_guard.generation = token_guard.generation.wrapping_add(1);
                token_guard.cached = None;
                token_guard.in_flight = None;
            }
            {
                let mut assertion_guard = self.plugin_assertion_mutex.lock().await;
                assertion_guard.invalidate_all();
            }
            let cleared_epoch = session_guard.session_epoch.wrapping_add(1);
            session_guard.session_epoch = cleared_epoch;
            session_guard.active_session = None;
            session_guard.entitlement_account_id = None;
            session_guard.entitlement = CloudEntitlement::default();
            session_guard.removed_from_account = false;
            let key_deleted =
                self.try_delete_content_key_locked(&mut session_guard, &rotated_account_id);
            if let Err(err) = self.store.clear() {
                error!(
                    error = %err,
                    "Failed to clear cloud session after device key rotation; cleared in memory and scheduled retry"
                );
                session_guard.pending_clear_epoch = Some(cleared_epoch);
                self.spawn_pending_clear_retry_locked(&mut session_guard);
            } else {
                session_guard.pending_clear_epoch = None;
                if !key_deleted {
                    self.spawn_pending_clear_retry_locked(&mut session_guard);
                }
            }
            self.publish_locked(&session_guard);
        }
    }

    fn publish_locked(&self, session_guard: &SessionState) {
        let stored = session_guard.active_session.as_ref();
        let state = session_state_from_stored(stored);
        let entitlement = match stored {
            Some(s)
                if session_guard.entitlement_account_id.as_deref()
                    == Some(s.account_id.as_str()) =>
            {
                session_guard.entitlement.clone()
            }
            _ => CloudEntitlement::default(),
        };
        self.snapshot_tx.send_replace(CloudSessionSnapshot {
            state,
            entitlement,
            removed_from_account: session_guard.removed_from_account,
        });
    }

    fn build_device_registration(&self) -> DeviceRegistration {
        let raw_name = (self.device_name_fn)();
        let trimmed_name = raw_name.trim();
        let name = if trimmed_name.is_empty() {
            "CrossPaste".to_owned()
        } else {
            truncate_chars(trimmed_name, MAX_DEVICE_NAME_CHARS)
        };
        let app_instance_id =
            truncate_chars(&self.app_info.app_instance_id, MAX_APP_INSTANCE_ID_CHARS);
        let client_version = truncate_chars(&self.app_info.app_version, MAX_CLIENT_VERSION_CHARS);
        DeviceRegistration {
            app_instance_id,
            name,
            platform: self.platform.clone(),
            sign_public_key: self.device_key.public_key_base64(),
            client_version: (!client_version.is_empty()).then_some(client_version),
        }
    }
}

enum WaitOrStart {
    Join(watch::Receiver<Option<CloudResult<AccessToken>>>),
    AwaitThenRetry(watch::Receiver<Option<CloudResult<AccessToken>>>),
    Start {
        generation: u64,
        tx: watch::Sender<Option<CloudResult<AccessToken>>>,
        rx: watch::Receiver<Option<CloudResult<AccessToken>>>,
    },
}

enum PluginAssertionWaitOrStart {
    Join(watch::Receiver<Option<CloudResult<PluginAssertionResponse>>>),
    Start {
        generation: u64,
        tx: watch::Sender<Option<CloudResult<PluginAssertionResponse>>>,
        rx: watch::Receiver<Option<CloudResult<PluginAssertionResponse>>>,
    },
}

async fn wait_for_refresh_result(
    rx: &mut watch::Receiver<Option<CloudResult<AccessToken>>>,
) -> CloudResult<AccessToken> {
    if let Some(result) = rx.borrow().clone() {
        return result;
    }
    match rx.wait_for(|v| v.is_some()).await {
        Ok(guard) => guard.clone().unwrap_or_else(|| {
            CloudResult::Failed(CloudFailure::network("token refresh channel closed"))
        }),
        Err(_) => CloudResult::Failed(CloudFailure::network("token refresh cancelled")),
    }
}

async fn wait_for_plugin_assertion_result(
    rx: &mut watch::Receiver<Option<CloudResult<PluginAssertionResponse>>>,
) -> CloudResult<PluginAssertionResponse> {
    if let Some(result) = rx.borrow().clone() {
        return result;
    }
    match rx.wait_for(|v| v.is_some()).await {
        Ok(guard) => guard.clone().unwrap_or_else(|| {
            CloudResult::Failed(CloudFailure::network("plugin assertion channel closed"))
        }),
        Err(_) => CloudResult::Failed(CloudFailure::network("plugin assertion cancelled")),
    }
}

fn session_state_from_stored(stored: Option<&StoredCloudSession>) -> CloudSessionState {
    match stored {
        Some(s) => CloudSessionState::SignedIn {
            account_id: s.account_id.clone(),
            device_id: s.device_id.clone(),
            provider: s.provider,
            email: s.email.clone(),
        },
        None => CloudSessionState::SignedOut,
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

pub fn current_cloud_platform() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(windows)]
    {
        "windows"
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    use crosspaste_crypto::SecureKeyPair;
    use tokio::sync::Notify;

    use super::*;
    use crate::account::client::BoxFuture;
    use crate::account::types::{CloudDevice, CloudIdentity, CloudQuota, ContentKeyResponse};

    #[derive(Default)]
    struct MemorySessionStore {
        stored: Mutex<Option<StoredCloudSession>>,
        fail_save: AtomicBool,
        fail_clear: AtomicBool,
    }

    impl CloudSessionStore for MemorySessionStore {
        fn load(&self) -> Option<StoredCloudSession> {
            self.stored.lock().unwrap().clone()
        }

        fn save(&self, session: StoredCloudSession) -> Result<(), String> {
            if self.fail_save.load(Ordering::Acquire) {
                return Err("disk full".into());
            }
            *self.stored.lock().unwrap() = Some(session);
            Ok(())
        }

        fn clear(&self) -> Result<(), String> {
            if self.fail_clear.load(Ordering::Acquire) {
                return Err("read-only state.json".into());
            }
            *self.stored.lock().unwrap() = None;
            Ok(())
        }
    }

    struct FakeCloudClient {
        start_responses: Mutex<VecDeque<CloudResult<EmailCodeStartResponse>>>,
        verify_responses: Mutex<VecDeque<CloudResult<AuthSessionResponse>>>,
        device_token_responses: Mutex<VecDeque<CloudResult<AccessToken>>>,
        account_responses: Mutex<VecDeque<CloudResult<CloudAccount>>>,
        content_key_responses: Mutex<VecDeque<CloudResult<ContentKeyResponse>>>,
        plugin_assertion_responses: Mutex<VecDeque<CloudResult<PluginAssertionResponse>>>,
        devices_responses: Mutex<VecDeque<CloudResult<CloudDeviceList>>>,
        remove_device_responses: Mutex<VecDeque<CloudResult<()>>>,
        delete_account_responses: Mutex<VecDeque<CloudResult<()>>>,
        device_token_calls: Mutex<Vec<DeviceTokenRequest>>,
        content_key_calls: Mutex<Vec<String>>,
        plugin_assertion_calls: Mutex<Vec<(String, String)>>,
        remove_device_calls: Mutex<Vec<(String, String)>>,
        delete_account_calls: Mutex<Vec<String>>,
        events: Mutex<Vec<&'static str>>,
        verify_delay_ms: AtomicU64,
        device_token_delay_ms: AtomicU64,
        plugin_assertion_delay_ms: AtomicU64,
        delete_account_started: Option<Arc<Notify>>,
        delete_account_release: Option<Arc<Notify>>,
        remove_device_started: Option<Arc<Notify>>,
        remove_device_release: Option<Arc<Notify>>,
    }

    impl Default for FakeCloudClient {
        fn default() -> Self {
            Self {
                start_responses: Mutex::default(),
                verify_responses: Mutex::default(),
                device_token_responses: Mutex::default(),
                account_responses: Mutex::default(),
                content_key_responses: Mutex::default(),
                plugin_assertion_responses: Mutex::default(),
                devices_responses: Mutex::default(),
                remove_device_responses: Mutex::default(),
                delete_account_responses: Mutex::default(),
                device_token_calls: Mutex::default(),
                content_key_calls: Mutex::default(),
                plugin_assertion_calls: Mutex::default(),
                remove_device_calls: Mutex::default(),
                delete_account_calls: Mutex::default(),
                events: Mutex::default(),
                verify_delay_ms: AtomicU64::new(0),
                device_token_delay_ms: AtomicU64::new(0),
                plugin_assertion_delay_ms: AtomicU64::new(0),
                delete_account_started: None,
                delete_account_release: None,
                remove_device_started: None,
                remove_device_release: None,
            }
        }
    }

    impl CloudAccountClient for FakeCloudClient {
        fn start_email_code<'a>(
            &'a self,
            _request: &'a EmailCodeStartRequest,
        ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>> {
            let resp = self
                .start_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(EmailCodeStartResponse {
                        challenge_id: "chg-1".into(),
                        retry_after_seconds: 60,
                        expires_in_seconds: 600,
                    })
                });
            Box::pin(async move { resp })
        }

        fn verify_email_code<'a>(
            &'a self,
            _request: &'a EmailCodeVerifyRequest,
        ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>> {
            self.events.lock().unwrap().push("verify_email_code_start");
            let delay = self.verify_delay_ms.load(Ordering::Relaxed);
            let resp = self
                .verify_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(AuthSessionResponse {
                        account_id: "acc-1".into(),
                        device_id: "dev-1".into(),
                        is_new_account: false,
                        token: AccessToken {
                            access_token: "jwt-initial".into(),
                            expires_in: 3600,
                            plan: CloudPlan::CloudMonthly,
                            quota: CloudQuota {
                                storage_bytes: 5_368_709_120,
                                max_item_bytes: 52_428_800,
                                retention_days: 30,
                            },
                        },
                    })
                });
            Box::pin(async move {
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                resp
            })
        }

        fn device_token<'a>(
            &'a self,
            request: &'a DeviceTokenRequest,
        ) -> BoxFuture<'a, CloudResult<AccessToken>> {
            self.device_token_calls
                .lock()
                .unwrap()
                .push(request.clone());
            let delay = self.device_token_delay_ms.load(Ordering::Relaxed);
            let resp = self
                .device_token_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(AccessToken {
                        access_token: "jwt-refreshed".into(),
                        expires_in: 3600,
                        plan: CloudPlan::None,
                        quota: CloudQuota::default(),
                    })
                });
            Box::pin(async move {
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                resp
            })
        }

        fn get_account<'a>(
            &'a self,
            _access_token: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudAccount>> {
            let resp = self
                .account_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(CloudAccount {
                        account_id: "acc-1".into(),
                        identities: vec![CloudIdentity {
                            provider: "email".into(),
                            subject: "alice@example.com".into(),
                        }],
                        plan: CloudPlan::CloudMonthly,
                        entitlement_ends_at: Some(1_800_000_000),
                        entitlements: Vec::new(),
                        quota: CloudQuota {
                            storage_bytes: 5_368_709_120,
                            max_item_bytes: 52_428_800,
                            retention_days: 30,
                        },
                        used_bytes: 1024,
                        created_at: 1_750_000_000,
                        can_delete_account: true,
                    })
                });
            Box::pin(async move { resp })
        }

        fn get_content_key<'a>(
            &'a self,
            access_token: &'a str,
        ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>> {
            self.content_key_calls
                .lock()
                .unwrap()
                .push(access_token.to_owned());
            let resp = self
                .content_key_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(ContentKeyResponse {
                        key_id: "ck_01".into(),
                        algorithm: "AES-256-GCM".into(),
                        key: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".into(),
                        created_at: 1_766_716_800,
                    })
                });
            Box::pin(async move { resp })
        }

        fn issue_plugin_assertion<'a>(
            &'a self,
            access_token: &'a str,
            request: &'a PluginAssertionRequest,
        ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>> {
            self.plugin_assertion_calls
                .lock()
                .unwrap()
                .push((access_token.to_owned(), request.plugin_id.clone()));
            let delay = self.plugin_assertion_delay_ms.load(Ordering::Relaxed);
            let plugin_id = request.plugin_id.clone();
            let resp = self
                .plugin_assertion_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(PluginAssertionResponse {
                        plugin_id,
                        email: "alice@example.com".into(),
                        account_assertion: "scoped-assertion-jwt".into(),
                        expires_in: 300,
                        expires_at: 1_760_000_300,
                        scope: "license:read license:activate".into(),
                    })
                });
            Box::pin(async move {
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                resp
            })
        }

        fn delete_account<'a>(&'a self, access_token: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            self.delete_account_calls
                .lock()
                .unwrap()
                .push(access_token.to_owned());
            let started = self.delete_account_started.clone();
            let release = self.delete_account_release.clone();
            let resp = self
                .delete_account_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(CloudResult::Ok(()));
            Box::pin(async move {
                if let Some(started) = started {
                    started.notify_waiters();
                }
                if let Some(release) = release {
                    release.notified().await;
                }
                resp
            })
        }

        fn get_devices<'a>(
            &'a self,
            _access_token: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudDeviceList>> {
            let resp = self
                .devices_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    CloudResult::Ok(CloudDeviceList {
                        devices: vec![CloudDevice {
                            device_id: "dev-1".into(),
                            app_instance_id: "inst-1".into(),
                            name: "MacBook Pro".into(),
                            platform: "macos".into(),
                            client_version: Some("3.0.0".into()),
                            created_at: 1_750_000_000,
                            last_seen_at: Some(1_760_000_000),
                            online: false,
                            is_current: true,
                            is_owner: true,
                            can_remove: false,
                        }],
                        max_devices: 5,
                        can_manage_devices: true,
                    })
                });
            Box::pin(async move { resp })
        }

        fn remove_device<'a>(
            &'a self,
            access_token: &'a str,
            device_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<()>> {
            self.remove_device_calls
                .lock()
                .unwrap()
                .push((access_token.to_owned(), device_id.to_owned()));
            let started = self.remove_device_started.clone();
            let release = self.remove_device_release.clone();
            let resp = self
                .remove_device_responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(CloudResult::Ok(()));
            Box::pin(async move {
                if let Some(started) = started {
                    started.notify_waiters();
                }
                if let Some(release) = release {
                    release.notified().await;
                }
                self.events.lock().unwrap().push("remove_device_done");
                resp
            })
        }
    }

    fn test_app_info() -> AppInfo {
        AppInfo {
            app_instance_id: "inst-1".into(),
            app_version: "3.0.0".into(),
            app_revision: "test".into(),
            user_name: "alice".into(),
            pairing_version: Some(3),
            max_transport_version: Some(4),
            tls_cert_spki_sha256: None,
        }
    }

    fn make_session(
        client: Arc<FakeCloudClient>,
        store: Arc<MemorySessionStore>,
        clock: Arc<AtomicI64>,
    ) -> Arc<CloudSession> {
        let key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));
        CloudSession::with_hooks(
            test_app_info(),
            client,
            key,
            "macos".into(),
            store,
            Arc::new(|| "MacBook Pro".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        )
    }

    #[tokio::test]
    async fn email_sign_in_caches_jwt_pre_refreshes_and_retries_401_once() {
        let client = Arc::new(FakeCloudClient::default());
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client.clone(), store.clone(), clock.clone());

        assert_eq!(
            session
                .verify_email_code("Alice@Example.com", "chg-1", "001234")
                .await,
            CloudResult::Ok(())
        );
        // Yield so background get_account can finish.
        tokio::task::yield_now().await;
        assert!(matches!(
            session.current_snapshot().state,
            CloudSessionState::SignedIn { ref account_id, .. } if account_id == "acc-1"
        ));

        // Cached JWT should be reused without calling device-token.
        assert!(session.refresh_devices().await.is_ok());
        assert_eq!(client.device_token_calls.lock().unwrap().len(), 0);

        // Advance within 120s lead window (3600 - 100 = 3500s later) -> proactive refresh.
        clock.fetch_add(3_500_000, Ordering::Relaxed);
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(AccessToken {
                access_token: "jwt-2".into(),
                expires_in: 3600,
                plan: CloudPlan::CloudMonthly,
                quota: CloudQuota::default(),
            }));
        assert!(session.refresh_devices().await.is_ok());
        assert_eq!(client.device_token_calls.lock().unwrap().len(), 1);

        // HTTP 401 on GET /v1/devices triggers a single forced refresh and retry.
        client
            .devices_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(401),
                code: Some("unauthorized".into()),
                message: None,
                retry_after_seconds: None,
                ..CloudFailure::default()
            }));
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(AccessToken {
                access_token: "jwt-3".into(),
                expires_in: 3600,
                plan: CloudPlan::CloudMonthly,
                quota: CloudQuota::default(),
            }));
        assert!(session.refresh_devices().await.is_ok());
        assert_eq!(client.device_token_calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn concurrent_token_refreshes_coalesce_into_single_flight() {
        let client = Arc::new(FakeCloudClient::default());
        client.device_token_delay_ms.store(40, Ordering::Relaxed);
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));
        store
            .save(StoredCloudSession {
                account_id: "acc-1".into(),
                device_id: "dev-1".into(),
                key_fingerprint: key.fingerprint(),
                provider: SignInProvider::Email,
                email: Some("alice@example.com".into()),
                entitlements: Vec::new(),
                entitlements_known: true,
                last_checked_at: 1_760_000_000_000,
            })
            .unwrap();
        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            key,
            "macos".into(),
            store,
            Arc::new(|| "Mac".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );

        let (a, b) = tokio::join!(session.refresh_account(), session.refresh_devices());
        assert!(a.is_ok());
        assert!(b.is_ok());
        assert_eq!(client.device_token_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn clock_skew_retries_once_and_device_revoked_signs_out_with_notice() {
        let client = Arc::new(FakeCloudClient::default());
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));
        store
            .save(StoredCloudSession {
                account_id: "acc-1".into(),
                device_id: "dev-1".into(),
                key_fingerprint: key.fingerprint(),
                provider: SignInProvider::Email,
                email: Some("alice@example.com".into()),
                entitlements: Vec::new(),
                entitlements_known: true,
                last_checked_at: 1_760_000_000_000 - CHECK_INTERVAL_MS - 1_000,
            })
            .unwrap();
        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            key,
            "macos".into(),
            store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );

        // First call returns ClockSkew -> retries with server_time and succeeds.
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::ClockSkew {
                server_time: 1_760_001_000,
            });
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(AccessToken {
                access_token: "jwt-skew-fixed".into(),
                expires_in: 3600,
                plan: CloudPlan::None,
                quota: CloudQuota::default(),
            }));
        session.check_if_due().await;
        {
            let calls = client.device_token_calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].timestamp, 1_760_001_000);
        }

        // Next forced refresh gets device_revoked -> signs out with removed_from_account notice.
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::SignedOut {
                code: "device_revoked".into(),
            });
        let res = session.force_refresh_access_token().await;
        assert!(matches!(res, CloudResult::SignedOut { .. }));
        let snap = session.current_snapshot();
        assert_eq!(snap.state, CloudSessionState::SignedOut);
        assert!(snap.removed_from_account);
        assert!(store.load().is_none());
    }

    #[tokio::test]
    async fn cancelled_sign_in_discards_late_verify_response() {
        let client = Arc::new(FakeCloudClient::default());
        client.verify_delay_ms.store(40, Ordering::Relaxed);
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client, store.clone(), clock);

        let verify_fut = session.verify_email_code("alice@example.com", "chg-1", "123456");
        let cancel_fut = async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            session.cancel_pending_sign_in();
        };
        let (result, ()) = tokio::join!(verify_fut, cancel_fut);
        assert!(matches!(
            result,
            CloudResult::Failed(ref f) if f.is_stale_sign_in()
        ));
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(store.load().is_none());
    }

    #[tokio::test]
    async fn cancelled_reserved_sign_in_attempt_is_discarded_before_verify_runs() {
        let client = Arc::new(FakeCloudClient::default());
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client.clone(), store.clone(), clock);

        // Unallocated attempt 0 is always rejected without hitting the network.
        let zero_result = session
            .verify_email_code_with_attempt(0, "alice@example.com", "chg-0", "123456")
            .await;
        assert!(matches!(
            zero_result,
            CloudResult::Failed(ref f) if f.is_stale_sign_in()
        ));

        // Simulate a UI thread reserving an attempt before spawning the verify worker, then
        // cancelling synchronously before the worker enters Rust `verify_email_code_with_attempt`.
        let cancelled_attempt = session.begin_sign_in_attempt();
        session.cancel_pending_sign_in();

        let late_result = session
            .verify_email_code_with_attempt(
                cancelled_attempt,
                "alice@example.com",
                "chg-cancelled",
                "123456",
            )
            .await;
        assert!(matches!(
            late_result,
            CloudResult::Failed(ref f) if f.is_stale_sign_in()
        ));
        assert!(
            client.events.lock().unwrap().is_empty(),
            "cancelled reserved attempt must abort before sending verify HTTP request"
        );
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(store.load().is_none());

        // A subsequent reserved attempt succeeds normally, and re-running the older cancelled
        // attempt still fails as stale without disturbing the committed session.
        let active_attempt = session.begin_sign_in_attempt();
        let active_result = session
            .verify_email_code_with_attempt(active_attempt, "alice@example.com", "chg-2", "654321")
            .await;
        assert!(matches!(active_result, CloudResult::Ok(())));
        assert!(matches!(
            session.current_snapshot().state,
            CloudSessionState::SignedIn { .. }
        ));
        assert!(store.load().is_some());

        let stale_retry = session
            .verify_email_code_with_attempt(
                cancelled_attempt,
                "alice@example.com",
                "chg-cancelled",
                "123456",
            )
            .await;
        assert!(matches!(
            stale_retry,
            CloudResult::Failed(ref f) if f.is_stale_sign_in()
        ));
        assert!(matches!(
            session.current_snapshot().state,
            CloudSessionState::SignedIn { .. }
        ));
    }

    #[tokio::test]
    async fn regenerated_device_key_clears_stored_session_on_init() {
        let client = Arc::new(FakeCloudClient::default());
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        store
            .save(StoredCloudSession {
                account_id: "acc-1".into(),
                device_id: "dev-1".into(),
                key_fingerprint: "old-fingerprint".into(),
                provider: SignInProvider::Email,
                email: Some("alice@example.com".into()),
                entitlements: Vec::new(),
                entitlements_known: true,
                last_checked_at: 1_760_000_000_000,
            })
            .unwrap();
        let session = make_session(client, store.clone(), clock);
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(store.load().is_none());
    }

    #[tokio::test]
    async fn cross_account_401_retry_aborts_instead_of_deleting_new_account() {
        let delete_started = Arc::new(Notify::new());
        let delete_release = Arc::new(Notify::new());
        let client = Arc::new(FakeCloudClient {
            delete_account_started: Some(delete_started.clone()),
            delete_account_release: Some(delete_release.clone()),
            ..FakeCloudClient::default()
        });
        // Account A sign-in response, then Account B sign-in response.
        {
            let mut verifies = client.verify_responses.lock().unwrap();
            verifies.push_back(CloudResult::Ok(AuthSessionResponse {
                account_id: "acc-a".into(),
                device_id: "dev-a".into(),
                is_new_account: false,
                token: AccessToken {
                    access_token: "jwt-a".into(),
                    expires_in: 3600,
                    plan: CloudPlan::None,
                    quota: CloudQuota::default(),
                },
            }));
            verifies.push_back(CloudResult::Ok(AuthSessionResponse {
                account_id: "acc-b".into(),
                device_id: "dev-b".into(),
                is_new_account: false,
                token: AccessToken {
                    access_token: "jwt-b".into(),
                    expires_in: 3600,
                    plan: CloudPlan::None,
                    quota: CloudQuota::default(),
                },
            }));
        }
        {
            let mut accounts = client.account_responses.lock().unwrap();
            accounts.push_back(CloudResult::Ok(CloudAccount {
                account_id: "acc-a".into(),
                identities: vec![CloudIdentity {
                    provider: "email".into(),
                    subject: "a@example.com".into(),
                }],
                plan: CloudPlan::None,
                entitlement_ends_at: None,
                entitlements: Vec::new(),
                quota: CloudQuota::default(),
                used_bytes: 0,
                created_at: 1_750_000_000,
                can_delete_account: true,
            }));
            accounts.push_back(CloudResult::Ok(CloudAccount {
                account_id: "acc-b".into(),
                identities: vec![CloudIdentity {
                    provider: "email".into(),
                    subject: "b@example.com".into(),
                }],
                plan: CloudPlan::None,
                entitlement_ends_at: None,
                entitlements: Vec::new(),
                quota: CloudQuota::default(),
                used_bytes: 0,
                created_at: 1_750_000_000,
                can_delete_account: true,
            }));
        }
        client
            .delete_account_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(401),
                code: Some("unauthorized".into()),
                message: None,
                retry_after_seconds: None,
                ..CloudFailure::default()
            }));

        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client.clone(), store, clock);

        assert_eq!(
            session
                .verify_email_code("a@example.com", "chg-a", "111111")
                .await,
            CloudResult::Ok(())
        );

        let started_waiter = delete_started.notified();
        let delete_task = {
            let session = Arc::clone(&session);
            tokio::spawn(async move { session.delete_account().await })
        };
        started_waiter.await;

        // While Account A's DELETE is awaiting its delayed 401, sign out and sign into Account B.
        session.sign_out().await.unwrap();
        assert_eq!(
            session
                .verify_email_code("b@example.com", "chg-b", "222222")
                .await,
            CloudResult::Ok(())
        );

        delete_release.notify_one();
        let delete_result = delete_task.await.unwrap();

        assert_eq!(
            delete_result,
            CloudResult::SignedOut {
                code: "session_changed".into()
            }
        );
        // DELETE /v1/account must only have been sent once with Account A's token — never Account B's.
        assert_eq!(
            *client.delete_account_calls.lock().unwrap(),
            vec!["jwt-a".to_owned()]
        );
        assert!(client.device_token_calls.lock().unwrap().is_empty());
        assert!(matches!(
            session.current_snapshot().state,
            CloudSessionState::SignedIn {
                ref account_id,
                ref device_id,
                ..
            } if account_id == "acc-b" && device_id == "dev-b"
        ));
    }

    #[tokio::test]
    async fn delete_account_device_revoked_does_not_report_deleted_and_keeps_notice() {
        let client = Arc::new(FakeCloudClient::default());
        client
            .delete_account_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(401),
                code: Some("unauthorized".into()),
                message: None,
                retry_after_seconds: None,
                ..CloudFailure::default()
            }));
        client
            .device_token_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::SignedOut {
                code: "device_revoked".into(),
            });

        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client, store.clone(), clock);

        assert_eq!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await,
            CloudResult::Ok(())
        );

        let res = session.delete_account().await;
        assert_eq!(
            res,
            CloudResult::SignedOut {
                code: "device_revoked".into()
            }
        );
        let snap = session.current_snapshot();
        assert_eq!(snap.state, CloudSessionState::SignedOut);
        assert!(snap.removed_from_account);
        assert!(store.load().is_none());
    }

    #[tokio::test]
    async fn persistence_failures_abort_sign_in_and_retry_sign_out_clear_after_recovery() {
        let client = Arc::new(FakeCloudClient::default());
        let store = Arc::new(MemorySessionStore::default());
        store.fail_save.store(true, Ordering::Release);
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            CloudDeviceKey::new(key_pair.clone()),
            "macos".into(),
            store.clone(),
            Arc::new(|| "MacBook Pro".into()),
            Arc::new({
                let clock = clock.clone();
                move || clock.load(Ordering::Relaxed)
            }),
        );
        session
            .persist_clear_retry_delay_ms
            .store(15, Ordering::Relaxed);

        let failed = session
            .verify_email_code("alice@example.com", "chg-1", "123456")
            .await;
        match failed {
            CloudResult::Failed(ref failure) => {
                assert!(failure.is_session_persist_failed());
                assert!(!failure.is_network_error());
            }
            other => panic!("expected Failed(session_persist_failed), got {other:?}"),
        }
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(store.load().is_none());

        // Allow save, sign in, then fail both remote revoke and local clear on sign-out.
        store.fail_save.store(false, Ordering::Release);
        assert_eq!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await,
            CloudResult::Ok(())
        );
        client
            .remove_device_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure::network("offline")));
        store.fail_clear.store(true, Ordering::Release);

        assert!(session.sign_out().await.is_err());
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert_eq!(
            session.get_valid_access_token(false, false).await,
            CloudResult::SignedOut {
                code: "no_session".into()
            }
        );
        // Persisted record is still on disk until storage recovers.
        assert!(store.load().is_some());

        // Once storage becomes writable again, the background retry clears persisted state so
        // restarting with the same store & device key stays SignedOut.
        store.fail_clear.store(false, Ordering::Release);
        for _ in 0..20 {
            if store.load().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(store.load().is_none());

        let restarted = CloudSession::with_hooks(
            test_app_info(),
            client,
            CloudDeviceKey::new(key_pair),
            "macos".into(),
            store,
            Arc::new(|| "MacBook Pro".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );
        assert_eq!(
            restarted.current_snapshot().state,
            CloudSessionState::SignedOut
        );
    }

    #[tokio::test]
    async fn sign_out_clear_retry_never_clobbers_subsequent_sign_in() {
        let client = Arc::new(FakeCloudClient::default());
        {
            let mut verifies = client.verify_responses.lock().unwrap();
            verifies.push_back(CloudResult::Ok(AuthSessionResponse {
                account_id: "acc-a".into(),
                device_id: "dev-a".into(),
                is_new_account: false,
                token: AccessToken {
                    access_token: "jwt-a".into(),
                    expires_in: 3600,
                    plan: CloudPlan::None,
                    quota: CloudQuota::default(),
                },
            }));
            verifies.push_back(CloudResult::Ok(AuthSessionResponse {
                account_id: "acc-b".into(),
                device_id: "dev-b".into(),
                is_new_account: false,
                token: AccessToken {
                    access_token: "jwt-b".into(),
                    expires_in: 3600,
                    plan: CloudPlan::None,
                    quota: CloudQuota::default(),
                },
            }));
        }
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            CloudDeviceKey::new(key_pair.clone()),
            "macos".into(),
            store.clone(),
            Arc::new(|| "MacBook Pro".into()),
            Arc::new({
                let clock = clock.clone();
                move || clock.load(Ordering::Relaxed)
            }),
        );
        session
            .persist_clear_retry_delay_ms
            .store(25, Ordering::Relaxed);

        assert_eq!(
            session
                .verify_email_code("a@example.com", "chg-a", "111111")
                .await,
            CloudResult::Ok(())
        );
        store.fail_clear.store(true, Ordering::Release);
        assert!(session.sign_out().await.is_err());

        // Storage recovers and the user signs into Account B before the pending clear retry fires.
        store.fail_clear.store(false, Ordering::Release);
        assert_eq!(
            session
                .verify_email_code("b@example.com", "chg-b", "222222")
                .await,
            CloudResult::Ok(())
        );

        // Wait well past the scheduled retry delay and verify Account B stays persisted.
        tokio::time::sleep(Duration::from_millis(75)).await;
        let persisted = store
            .load()
            .expect("new sign-in must not be cleared by stale retry");
        assert_eq!(persisted.account_id, "acc-b");
        assert_eq!(persisted.device_id, "dev-b");

        let restarted = CloudSession::with_hooks(
            test_app_info(),
            client,
            CloudDeviceKey::new(key_pair),
            "macos".into(),
            store,
            Arc::new(|| "MacBook Pro".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );
        assert!(matches!(
            restarted.current_snapshot().state,
            CloudSessionState::SignedIn { ref account_id, .. } if account_id == "acc-b"
        ));
    }

    #[tokio::test]
    async fn cancelled_sign_in_does_not_let_next_sign_in_bypass_in_flight_revoke() {
        let revoke_started = Arc::new(Notify::new());
        let revoke_release = Arc::new(Notify::new());
        let client = Arc::new(FakeCloudClient {
            remove_device_started: Some(revoke_started.clone()),
            remove_device_release: Some(revoke_release.clone()),
            ..FakeCloudClient::default()
        });
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client.clone(), store, clock);

        assert_eq!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await,
            CloudResult::Ok(())
        );
        client.events.lock().unwrap().clear();

        let started_waiter = revoke_started.notified();
        session.sign_out().await.unwrap();
        started_waiter.await;

        // First re-sign-in waits on the pending revoke, then gets cancelled before revoke finishes.
        let first_attempt = {
            let session = Arc::clone(&session);
            tokio::spawn(async move {
                session
                    .verify_email_code("alice@example.com", "chg-2", "654321")
                    .await
            })
        };
        tokio::task::yield_now().await;
        first_attempt.abort();
        let _ = first_attempt.await;

        // Second re-sign-in must still wait until the in-flight revoke completes.
        let second_attempt = {
            let session = Arc::clone(&session);
            tokio::spawn(async move {
                session
                    .verify_email_code("alice@example.com", "chg-3", "999999")
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            client.events.lock().unwrap().is_empty(),
            "verify_email_code must not run before in-flight sign-out revoke finishes"
        );

        revoke_release.notify_one();
        assert_eq!(second_attempt.await.unwrap(), CloudResult::Ok(()));
        assert_eq!(
            *client.events.lock().unwrap(),
            vec!["remove_device_done", "verify_email_code_start"]
        );
    }

    #[tokio::test]
    async fn account_entitlements_hydrate_persist_across_restart_and_clear_on_sign_out() {
        let client = Arc::new(FakeCloudClient::default());
        client
            .account_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(CloudAccount {
                account_id: "acc-1".into(),
                identities: vec![CloudIdentity {
                    provider: "email".into(),
                    subject: "alice@example.com".into(),
                }],
                plan: CloudPlan::None,
                entitlement_ends_at: None,
                entitlements: vec![
                    " com.crosspaste.mouse.v1 ".into(),
                    "com.crosspaste.mouse.v1".into(),
                ],
                quota: CloudQuota::default(),
                used_bytes: 0,
                created_at: 1_750_000_000,
                can_delete_account: true,
            }));

        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            CloudDeviceKey::new(key_pair.clone()),
            "macos".into(),
            store.clone(),
            Arc::new(|| "MacBook Pro".into()),
            Arc::new({
                let clock = clock.clone();
                move || clock.load(Ordering::Relaxed)
            }),
        );

        assert_eq!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await,
            CloudResult::Ok(())
        );
        // Wait for background account hydration.
        for _ in 0..20 {
            if !session
                .current_snapshot()
                .entitlement
                .entitlements
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            session.current_snapshot().entitlement.entitlements,
            vec!["com.crosspaste.mouse.v1".to_owned()]
        );

        // Forced device-token refresh preserves entitlements.
        assert!(session.force_refresh_access_token().await.is_ok());
        assert_eq!(
            session.current_snapshot().entitlement.entitlements,
            vec!["com.crosspaste.mouse.v1".to_owned()]
        );

        // Restarting with the same store restores cached entitlements immediately (offline-safe).
        let restarted = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            CloudDeviceKey::new(key_pair),
            "macos".into(),
            store.clone(),
            Arc::new(|| "MacBook Pro".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );
        assert_eq!(
            restarted.current_snapshot().entitlement.entitlements,
            vec!["com.crosspaste.mouse.v1".to_owned()]
        );

        // Signing out clears entitlements immediately.
        restarted.sign_out().await.unwrap();
        assert!(
            restarted
                .current_snapshot()
                .entitlement
                .entitlements
                .is_empty()
        );
        assert!(store.load().is_none());
    }

    #[tokio::test]
    async fn plugin_assertion_caches_coalesces_refreshes_and_invalidates_on_sign_out() {
        let client = Arc::new(FakeCloudClient::default());
        client
            .plugin_assertion_delay_ms
            .store(30, Ordering::Relaxed);
        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let session = make_session(client.clone(), store, clock.clone());

        // Signed out -> no network call.
        assert_eq!(
            session
                .get_plugin_account_assertion("com.crosspaste.mouse")
                .await,
            CloudResult::SignedOut {
                code: "no_session".into()
            }
        );
        assert!(client.plugin_assertion_calls.lock().unwrap().is_empty());

        assert_eq!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await,
            CloudResult::Ok(())
        );

        client
            .plugin_assertion_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(PluginAssertionResponse {
                plugin_id: "com.crosspaste.mouse".into(),
                email: "alice@example.com".into(),
                account_assertion: "assertion-1".into(),
                expires_in: 300,
                expires_at: 1_760_000_300,
                scope: "license:read license:activate".into(),
            }));

        // Two concurrent callers coalesce into a single POST /v1/account/plugin-assertion call.
        let (a, b) = tokio::join!(
            session.get_plugin_account_assertion("com.crosspaste.mouse"),
            session.get_plugin_account_assertion("com.crosspaste.mouse"),
        );
        let a = match a {
            CloudResult::Ok(v) => v,
            other => panic!("unexpected result: {other:?}"),
        };
        let b = match b {
            CloudResult::Ok(v) => v,
            other => panic!("unexpected result: {other:?}"),
        };
        assert_eq!(a.account_assertion, "assertion-1");
        assert_eq!(b.account_assertion, "assertion-1");
        assert_ne!(a.account_assertion, "jwt-initial");
        assert_eq!(client.plugin_assertion_calls.lock().unwrap().len(), 1);

        // Subsequent call within cache window (200s < 300 - 30 = 270s) reuses cached assertion.
        clock.fetch_add(200_000, Ordering::Relaxed);
        let cached = session
            .get_plugin_account_assertion("com.crosspaste.mouse")
            .await;
        assert!(matches!(
            cached,
            CloudResult::Ok(ref resp) if resp.account_assertion == "assertion-1"
        ));
        assert_eq!(client.plugin_assertion_calls.lock().unwrap().len(), 1);

        // Advance into the 30s lead window (275s elapsed) -> refreshes cleanly (with 401 retry!).
        clock.fetch_add(75_000, Ordering::Relaxed);
        client
            .plugin_assertion_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Failed(CloudFailure {
                status: Some(401),
                code: Some("unauthorized".into()),
                message: None,
                retry_after_seconds: None,
                ..CloudFailure::default()
            }));
        client
            .plugin_assertion_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(PluginAssertionResponse {
                plugin_id: "com.crosspaste.mouse".into(),
                email: "alice@example.com".into(),
                account_assertion: "assertion-2".into(),
                expires_in: 300,
                expires_at: 1_760_000_575,
                scope: "license:read license:activate".into(),
            }));
        let refreshed = session
            .get_plugin_account_assertion("com.crosspaste.mouse")
            .await;
        assert!(matches!(
            refreshed,
            CloudResult::Ok(ref resp) if resp.account_assertion == "assertion-2"
        ));
        assert_eq!(client.device_token_calls.lock().unwrap().len(), 1);
        assert_eq!(client.plugin_assertion_calls.lock().unwrap().len(), 3);

        // Sign out immediately invalidates the assertion cache.
        session.sign_out().await.unwrap();
        assert_eq!(
            session
                .get_plugin_account_assertion("com.crosspaste.mouse")
                .await,
            CloudResult::SignedOut {
                code: "no_session".into()
            }
        );
    }

    #[tokio::test]
    async fn legacy_session_with_unknown_entitlements_hydrates_immediately_in_check_if_due() {
        let client = Arc::new(FakeCloudClient::default());
        client
            .account_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(CloudAccount {
                account_id: "acc-1".into(),
                identities: vec![CloudIdentity {
                    provider: "email".into(),
                    subject: "buyer@example.com".into(),
                }],
                plan: CloudPlan::None,
                entitlement_ends_at: None,
                entitlements: vec!["com.crosspaste.mouse.v1".into()],
                quota: CloudQuota::default(),
                used_bytes: 0,
                created_at: 1_760_000_000,
                can_delete_account: true,
            }));

        let store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));
        // Simulates a pre-Stage-4 persisted session checked only 1 hour ago with no `entitlements`.
        let legacy_json = serde_json::json!({
            "accountId": "acc-1",
            "deviceId": "dev-1",
            "keyFingerprint": key.fingerprint(),
            "provider": "email",
            "email": "buyer@example.com",
            "lastCheckedAt": 1_760_000_000_000_i64 - 3_600_000,
        });
        let legacy_session: StoredCloudSession = serde_json::from_value(legacy_json).unwrap();
        assert!(!legacy_session.entitlements_known);
        store.save(legacy_session).unwrap();

        let session = CloudSession::with_hooks(
            test_app_info(),
            client.clone(),
            key,
            "macos".into(),
            store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );

        // Before hydration completes, entitlements are marked unknown (not falsely confirmed empty).
        let before = session.current_snapshot();
        assert!(!before.entitlement.entitlements_known);
        assert!(before.entitlement.entitlements.is_empty());

        // `check_if_due()` bypasses the 24h throttle to hydrate missing entitlements immediately.
        session.check_if_due().await;
        let after = session.current_snapshot();
        assert!(after.entitlement.entitlements_known);
        assert_eq!(
            after.entitlement.entitlements,
            vec!["com.crosspaste.mouse.v1".to_owned()]
        );
        let persisted = store.load().unwrap();
        assert!(persisted.entitlements_known);
        assert_eq!(
            persisted.entitlements,
            vec!["com.crosspaste.mouse.v1".to_owned()]
        );

        // A second `check_if_due()` within 24h is now a no-op (no redundant account fetch).
        let calls_after_first = client.device_token_calls.lock().unwrap().len();
        session.check_if_due().await;
        assert_eq!(
            client.device_token_calls.lock().unwrap().len(),
            calls_after_first
        );
    }

    #[tokio::test]
    async fn content_key_caches_recovers_from_corruption_rotates_and_erases_on_sign_out_and_delete()
    {
        use crate::account::content_key::FileCloudContentKeyStore;
        use crate::secure_store::PlainProtector;

        let dir = tempfile::tempdir().unwrap();
        let encrypt_dir = dir.path().join("encrypt");
        let key_store = Arc::new(FileCloudContentKeyStore::with_protector(
            encrypt_dir.clone(),
            Arc::new(PlainProtector),
        ));
        let client = Arc::new(FakeCloudClient::default());
        let session_store = Arc::new(MemorySessionStore::default());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let device_key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));

        let session = CloudSession::with_hooks_and_content_key_store(
            test_app_info(),
            client.clone(),
            device_key.clone(),
            "macos".into(),
            session_store.clone(),
            key_store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new({
                let clock = clock.clone();
                move || clock.load(Ordering::Relaxed)
            }),
        );

        // Signed out -> SignedOut("no_session").
        assert_eq!(
            session.get_content_key(None).await,
            CloudResult::SignedOut {
                code: "no_session".into()
            }
        );

        // Sign in and fetch content key -> hits server once and persists locally.
        assert!(
            session
                .verify_email_code("alice@example.com", "chg-1", "123456")
                .await
                .is_ok()
        );
        let first = match session.get_content_key(None).await {
            CloudResult::Ok(k) => k,
            other => panic!("expected Ok content key, got {other:?}"),
        };
        assert_eq!(first.key_id, "ck_01");
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 1);
        assert!(key_store.file_path_for("acc-1").exists());

        // Second call hits local store without another network fetch.
        let cached = match session.get_content_key(Some("ck_01")).await {
            CloudResult::Ok(k) => k,
            other => panic!("expected cached content key, got {other:?}"),
        };
        assert_eq!(cached, first);
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 1);

        // Corrupt the on-disk file -> does not fail, transparently re-fetches and heals cache.
        std::fs::write(key_store.file_path_for("acc-1"), b"corrupt-bytes").unwrap();
        let healed = match session.get_content_key(None).await {
            CloudResult::Ok(k) => k,
            other => panic!("expected healed content key, got {other:?}"),
        };
        assert_eq!(healed, first);
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 2);
        assert_eq!(key_store.load("acc-1"), Some(first.clone()));

        // Key rotation: requesting expected_key_id "ck_02" bypasses stale "ck_01" and fetches new key.
        client
            .content_key_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(ContentKeyResponse {
                key_id: "ck_02".into(),
                algorithm: "AES-256-GCM".into(),
                key: "8OHSw7Sllod4aVpLPC0eDwESIzRFVmd4iZqrvM3e7/A=".into(),
                created_at: 1_766_800_000,
            }));
        let rotated = match session.get_content_key(Some("ck_02")).await {
            CloudResult::Ok(k) => k,
            other => panic!("expected rotated content key, got {other:?}"),
        };
        assert_eq!(rotated.key_id, "ck_02");
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 3);
        assert_eq!(key_store.load("acc-1").unwrap().key_id, "ck_02");

        // Requesting a retired expected_key_id ("ck_01") while server returns active "ck_02"
        // must fail with content_key_id_mismatch rather than returning the wrong key as Ok,
        // while keeping the server's valid active key ("ck_02") cached for other callers.
        client
            .content_key_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(ContentKeyResponse {
                key_id: "ck_02".into(),
                algorithm: "AES-256-GCM".into(),
                key: "8OHSw7Sllod4aVpLPC0eDwESIzRFVmd4iZqrvM3e7/A=".into(),
                created_at: 1_766_800_000,
            }));
        match session.get_content_key(Some("ck_01")).await {
            CloudResult::Failed(failure) => {
                assert!(failure.is_content_key_id_mismatch(), "{failure:?}");
            }
            other => panic!("expected content_key_id_mismatch failure, got {other:?}"),
        }
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 4);
        assert_eq!(key_store.load("acc-1").unwrap().key_id, "ck_02");
        // Subsequent call without expected_key_id reuses cached "ck_02" with no extra fetch.
        match session.get_content_key(None).await {
            CloudResult::Ok(k) => assert_eq!(k.key_id, "ck_02"),
            other => panic!("expected cached ck_02, got {other:?}"),
        }
        assert_eq!(client.content_key_calls.lock().unwrap().len(), 4);

        // Sign out actively erases persisted content key.
        session.sign_out().await.unwrap();
        assert!(!key_store.file_path_for("acc-1").exists());
        assert_eq!(key_store.load("acc-1"), None);

        // Sign in again, populate key, then delete_account() actively erases persisted key.
        assert!(
            session
                .verify_email_code("alice@example.com", "chg-2", "123456")
                .await
                .is_ok()
        );
        assert!(session.get_content_key(None).await.is_ok());
        assert!(key_store.file_path_for("acc-1").exists());
        assert_eq!(session.delete_account().await, CloudResult::Ok(()));
        assert!(!key_store.file_path_for("acc-1").exists());
        assert_eq!(key_store.load("acc-1"), None);

        // Startup signing-key rotation actively erases the stale account's persisted content key.
        session_store
            .save(StoredCloudSession {
                account_id: "acc-stale".into(),
                device_id: "dev-stale".into(),
                key_fingerprint: "old-fingerprint".into(),
                provider: SignInProvider::Email,
                email: Some("stale@example.com".into()),
                entitlements: Vec::new(),
                entitlements_known: false,
                last_checked_at: 0,
            })
            .unwrap();
        assert!(key_store.save("acc-stale", &first));
        assert!(key_store.file_path_for("acc-stale").exists());
        let restarted = CloudSession::with_hooks_and_content_key_store(
            test_app_info(),
            client,
            device_key,
            "macos".into(),
            session_store,
            key_store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );
        assert_eq!(
            restarted.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(!key_store.file_path_for("acc-stale").exists());
    }

    #[tokio::test]
    async fn failed_content_key_delete_retries_without_clobbering_resigned_in_account() {
        use std::sync::atomic::AtomicBool;

        struct FlakyDeleteContentKeyStore {
            inner: InMemoryCloudContentKeyStore,
            fail_delete: AtomicBool,
        }

        impl FlakyDeleteContentKeyStore {
            fn new() -> Self {
                Self {
                    inner: InMemoryCloudContentKeyStore::default(),
                    fail_delete: AtomicBool::new(false),
                }
            }
        }

        impl CloudContentKeyStore for FlakyDeleteContentKeyStore {
            fn load(&self, account_id: &str) -> Option<CloudContentKey> {
                self.inner.load(account_id)
            }

            fn save(&self, account_id: &str, content_key: &CloudContentKey) -> bool {
                self.inner.save(account_id, content_key)
            }

            fn delete(&self, account_id: &str) -> bool {
                if self.fail_delete.load(Ordering::Acquire) {
                    return false;
                }
                self.inner.delete(account_id)
            }
        }

        let client = Arc::new(FakeCloudClient::default());
        let session_store = Arc::new(MemorySessionStore::default());
        let key_store = Arc::new(FlakyDeleteContentKeyStore::new());
        let clock = Arc::new(AtomicI64::new(1_760_000_000_000));
        let device_key = CloudDeviceKey::new(Arc::new(SecureKeyPair::generate()));

        let session = CloudSession::with_hooks_and_content_key_store(
            test_app_info(),
            client.clone(),
            device_key.clone(),
            "macos".into(),
            session_store.clone(),
            key_store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new({
                let clock = clock.clone();
                move || clock.load(Ordering::Relaxed)
            }),
        );
        session
            .persist_clear_retry_delay_ms
            .store(15, Ordering::Relaxed);

        // 1. Sign in as acc-1, cache key, then fail content-key delete during sign-out while
        //    session store clear succeeds.
        assert!(
            session
                .verify_email_code("a@example.com", "chg-1", "111111")
                .await
                .is_ok()
        );
        assert!(session.get_content_key(None).await.is_ok());
        assert!(key_store.load("acc-1").is_some());

        key_store.fail_delete.store(true, Ordering::Release);
        assert!(session.sign_out().await.is_err());
        assert_eq!(
            session.current_snapshot().state,
            CloudSessionState::SignedOut
        );
        assert!(session_store.load().is_none());
        assert!(key_store.load("acc-1").is_some());

        // Recover delete capability -> background retry erases acc-1's lingering key.
        key_store.fail_delete.store(false, Ordering::Release);
        for _ in 0..20 {
            if key_store.load("acc-1").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(key_store.load("acc-1"), None);
        // Subsequent sign_out while signed out now succeeds cleanly.
        assert!(session.sign_out().await.is_ok());

        // 2. Re-signing into the SAME account before the retry fires cancels pending deletion so
        //    the newly signed-in session's content key is never clobbered.
        session
            .persist_clear_retry_delay_ms
            .store(30, Ordering::Relaxed);
        assert!(
            session
                .verify_email_code("a@example.com", "chg-2", "111111")
                .await
                .is_ok()
        );
        assert!(session.get_content_key(None).await.is_ok());
        key_store.fail_delete.store(true, Ordering::Release);
        assert!(session.sign_out().await.is_err());

        key_store.fail_delete.store(false, Ordering::Release);
        assert!(
            session
                .verify_email_code("a@example.com", "chg-3", "111111")
                .await
                .is_ok()
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            key_store.load("acc-1").is_some(),
            "retry must not delete key of re-signed-in account"
        );

        // 3. Signing into a DIFFERENT account (`acc-2`) after `acc-1` sign-out delete failed still
        //    allows the retry to purge `acc-1` while keeping `acc-2`'s key intact.
        client
            .verify_responses
            .lock()
            .unwrap()
            .push_back(CloudResult::Ok(AuthSessionResponse {
                account_id: "acc-2".into(),
                device_id: "dev-2".into(),
                is_new_account: false,
                token: AccessToken {
                    access_token: "jwt-2".into(),
                    expires_in: 3600,
                    plan: CloudPlan::None,
                    quota: CloudQuota::default(),
                },
            }));
        key_store.fail_delete.store(true, Ordering::Release);
        assert!(session.sign_out().await.is_err());
        key_store.fail_delete.store(false, Ordering::Release);
        assert!(
            session
                .verify_email_code("b@example.com", "chg-4", "222222")
                .await
                .is_ok()
        );
        assert!(session.get_content_key(None).await.is_ok());

        for _ in 0..20 {
            if key_store.load("acc-1").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(key_store.load("acc-1"), None);
        assert!(key_store.load("acc-2").is_some());

        // 4. Startup signing-key rotation failure queues retry and `try_flush_pending_clear_now`
        //    purges the stale key once storage recovers.
        let stale_key = key_store.load("acc-2").unwrap();
        assert!(key_store.save("acc-rot", &stale_key));
        session_store
            .save(StoredCloudSession {
                account_id: "acc-rot".into(),
                device_id: "dev-rot".into(),
                key_fingerprint: "old-fingerprint".into(),
                provider: SignInProvider::Email,
                email: Some("rot@example.com".into()),
                entitlements: Vec::new(),
                entitlements_known: false,
                last_checked_at: 0,
            })
            .unwrap();
        key_store.fail_delete.store(true, Ordering::Release);
        let rotated = CloudSession::with_hooks_and_content_key_store(
            test_app_info(),
            client,
            device_key,
            "macos".into(),
            session_store,
            key_store.clone(),
            Arc::new(|| "Mac".into()),
            Arc::new(move || clock.load(Ordering::Relaxed)),
        );
        assert!(key_store.load("acc-rot").is_some());
        key_store.fail_delete.store(false, Ordering::Release);
        rotated.try_flush_pending_clear_now();
        assert_eq!(key_store.load("acc-rot"), None);
    }
}
