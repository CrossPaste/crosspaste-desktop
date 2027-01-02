//! Port of Kotlin `PairingProtocolV3Service` and `PairingProtocolV3Results`.
//!
//! Acceptor role (server side): `handle_intent`, `handle_proof`, `handle_commit`,
//! `handle_cancel` back the `/sync/pairing/v3/...` endpoints; the service rotates PIN
//! generations and expires sessions. Kotlin `PairingV3ServerResult` becomes
//! `Result<T, PairingV3ErrorCode>`: `Err` carries the wire error code exactly as the peer must
//! see it. Every proof-stage rejection (wrong PIN, transcript, confirmation, or identity
//! mismatch, and a malformed share) collapses to `PairingProofInvalid` and spends the same
//! budgets.
//!
//! Initiator role (client side): `start_pairing`, then the user enters the PIN, then
//! `submit_pin`; `refresh_offer` adopts a rotated generation and `retry_commit` finishes an
//! interrupted commit.
//!
//! Neither role adopts a transcript hash from the peer: each recomputes it from its own session.

mod acceptor;
mod initiator;
mod runtime;
mod state_machine;
mod validation;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;
use crosspaste_crypto::pairing::{QR_TOKEN_ID_SIZE, Spake2PakeProvider};
use tokio::task::JoinHandle;

use self::runtime::{AcceptorRuntime, InitiatorRuntime};
use super::acceptance_window::PairingAcceptanceWindow;
use super::qr_token_service::QrTokenService;
use super::rate_limiter::PairingRateLimiter;
use super::receipt_cache::PairingReceiptCache;
use super::session_store::PairingSessionStore;
use super::{
    Clock, DEFAULT_GENERATION_GRACE_MILLIS, DEFAULT_PIN_LIFETIME_MILLIS,
    DEFAULT_SESSION_TTL_MILLIS, lock,
};
use crate::net::client_api::ClientApiError;
use crate::net::client_api::pairing_v3::PairingV3Transport;
use crate::secure::SecureStore;

/// Frozen as empty until the first capability negotiation ships.
const NEGOTIATED_CAPABILITIES: [String; 0] = [];
/// Lengths in UTF-16 code units, as Kotlin's `String.length`.
const MAX_DISPLAY_NAME_LENGTH: usize = 128;

/// Kotlin's `pinLifetime`, `generationGrace`, and `sessionTtl` constructor defaults.
#[derive(Debug, Clone, Copy)]
pub struct PairingV3Timings {
    pub pin_lifetime_millis: i64,
    pub generation_grace_millis: i64,
    pub session_ttl_millis: i64,
}

impl Default for PairingV3Timings {
    fn default() -> Self {
        Self {
            pin_lifetime_millis: DEFAULT_PIN_LIFETIME_MILLIS,
            generation_grace_millis: DEFAULT_GENERATION_GRACE_MILLIS,
            session_ttl_millis: DEFAULT_SESSION_TTL_MILLIS,
        }
    }
}

/// Outcome of the initiator-side intent → offer exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3StartResult {
    /// The session is created locally and waits for the user-entered PIN.
    Started {
        session_id: String,
        token_generation: i64,
        pin_expires_at: i64,
        peer_key_fingerprint_display: String,
    },
    Refused(PairingV3ErrorCode),
    /// Transport failure without a v3 error code; the caller may retry.
    NetworkError(ClientApiError),
}

/// Outcome of the initiator-side proof → commit sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3PinResult {
    /// Both peers committed; the peer's crypt key is persisted locally.
    Paired {
        peer_app_instance_id: String,
    },
    Refused(PairingV3ErrorCode),
    /// Transport failure. With `commit_pending` the session holds a verified transcript in
    /// `Committing` and `retry_commit` can finish without a new PIN. Otherwise the proof
    /// response was lost: the acceptor may have verified the proof, so this session cannot be
    /// proven again and the caller must cancel it and start a fresh one.
    NetworkError {
        failure: ClientApiError,
        commit_pending: bool,
    },
}

/// Outcome of re-fetching the acceptor's current offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3RefreshResult {
    Refreshed {
        token_generation: i64,
        pin_expires_at: i64,
    },
    Refused(PairingV3ErrorCode),
    NetworkError(ClientApiError),
}

#[cfg(test)]
pub(super) struct TestCommitPause {
    pub(super) session_id: String,
    pub(super) entered: Arc<tokio::sync::Notify>,
    pub(super) release: Arc<tokio::sync::Notify>,
}

pub struct PairingProtocolV3Service {
    app_info: AppInfo,
    transport: Arc<dyn PairingV3Transport>,
    pake_provider: Arc<Spake2PakeProvider>,
    receipt_cache: Arc<PairingReceiptCache>,
    rate_limiter: Arc<PairingRateLimiter>,
    secure_store: Arc<SecureStore>,
    session_store: Arc<PairingSessionStore>,
    acceptance_window: Arc<PairingAcceptanceWindow>,
    qr_token_service: Option<Arc<QrTokenService>>,
    local_display_name: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    timings: PairingV3Timings,
    now_epoch_millis: Clock,
    /// Monotonic clock governing PIN rotation waits and local deadline comparisons. Defaults to
    /// `now_epoch_millis` for deterministic unit tests; production injects
    /// [`crate::pairing::monotonic_clock`].
    monotonic_clock: Clock,
    acceptor_runtimes: Mutex<HashMap<String, Arc<AcceptorRuntime>>>,
    initiator_runtimes: Mutex<HashMap<String, Arc<InitiatorRuntime>>>,
    maintenance_task: Mutex<Option<JoinHandle<()>>>,
    #[cfg(test)]
    after_begin_commit_pause: Mutex<Option<TestCommitPause>>,
}

impl PairingProtocolV3Service {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        transport: Arc<dyn PairingV3Transport>,
        pake_provider: Arc<Spake2PakeProvider>,
        receipt_cache: Arc<PairingReceiptCache>,
        rate_limiter: Arc<PairingRateLimiter>,
        secure_store: Arc<SecureStore>,
        session_store: Arc<PairingSessionStore>,
        acceptance_window: Arc<PairingAcceptanceWindow>,
        is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        timings: PairingV3Timings,
        now_epoch_millis: Clock,
    ) -> Self {
        let monotonic_clock = now_epoch_millis.clone();
        Self {
            app_info,
            transport,
            pake_provider,
            receipt_cache,
            rate_limiter,
            secure_store,
            session_store,
            acceptance_window,
            qr_token_service: None,
            local_display_name: None,
            is_pairing_v3_enabled,
            timings,
            now_epoch_millis,
            monotonic_clock,
            acceptor_runtimes: Mutex::default(),
            initiator_runtimes: Mutex::default(),
            maintenance_task: Mutex::default(),
            #[cfg(test)]
            after_begin_commit_pause: Mutex::default(),
        }
    }

    pub fn with_monotonic_clock(mut self, monotonic_clock: Clock) -> Self {
        self.monotonic_clock = monotonic_clock;
        self
    }

    /// Wires [`QrTokenService`] so this service accepts `POST /sync/pairing/v3/qr/intent` while
    /// the local Pairing Code QR view is active, enforces failure-threshold rotation, and rotates
    /// immediately upon a committed QR-v3 pairing.
    pub fn with_qr_token_service(mut self, qr_token_service: Arc<QrTokenService>) -> Self {
        self.qr_token_service = Some(qr_token_service);
        self
    }

    /// Overrides the local display name advertised in Pairing v3 intents, falling back to
    /// `app_info.user_name` when unset, blank, or `"Unknown"`.
    pub fn with_local_display_name(
        mut self,
        local_display_name: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        self.local_display_name = Some(local_display_name);
        self
    }

    /// Cancels all active acceptor-role QR sessions that have not yet entered `Committing`
    /// (invoked when the Pairing Code QR screen is closed or hidden).
    pub async fn cancel_active_qr_sessions(&self) {
        for session_id in self.session_store.cancel_active_qr_sessions().await {
            self.cleanup_runtime(&session_id);
        }
    }

    /// Cancels all remaining pre-commit acceptor-role QR sessions bound to `qr_token_id` once
    /// that slot has been consumed or invalidated.
    pub(super) async fn cancel_qr_sessions_for_token(&self, qr_token_id: &[u8; QR_TOKEN_ID_SIZE]) {
        for session_id in self
            .session_store
            .cancel_qr_sessions_for_token(qr_token_id)
            .await
        {
            self.cleanup_runtime(&session_id);
        }
    }

    pub fn acceptance_window(&self) -> &Arc<PairingAcceptanceWindow> {
        &self.acceptance_window
    }

    pub fn session_store(&self) -> &Arc<PairingSessionStore> {
        &self.session_store
    }

    /// Downgrade guard: legacy trust is refused while either v3 role is active for the peer.
    pub fn has_active_session(&self, app_instance_id: &str) -> bool {
        self.session_store
            .active_sessions()
            .iter()
            .any(|session| session.peer_app_instance_id == app_instance_id)
    }

    /// True when this device recently accepted a Pairing v3 commit for `app_instance_id`
    /// within `grace_millis` and the peer has not yet completed an authenticated exchange.
    pub fn is_within_commit_grace(&self, app_instance_id: &str, grace_millis: i64) -> bool {
        self.receipt_cache
            .has_recent_commit_for_peer(app_instance_id, grace_millis)
    }

    /// True while an unexpired commit receipt for `app_instance_id` is still retryable and the
    /// peer has not yet completed an authenticated exchange.
    pub fn has_unconfirmed_commit(&self, app_instance_id: &str) -> bool {
        self.receipt_cache
            .has_unconfirmed_commit_for_peer(app_instance_id)
    }

    /// Clears post-commit protection for `app_instance_id` once the peer proves key possession.
    pub fn mark_peer_authenticated(&self, app_instance_id: &str) {
        self.receipt_cache.mark_peer_authenticated(app_instance_id);
    }

    fn local_pairing_identity(&self) -> state_machine::LocalPairingIdentity<'_> {
        state_machine::LocalPairingIdentity {
            app_instance_id: &self.app_info.app_instance_id,
            key_pair: self.secure_store.secure_key_pair(),
        }
    }

    fn spki_ownership(&self, spki: &crosspaste_crypto::SpkiSha256) -> state_machine::SpkiOwnership {
        match self.secure_store.find_peer_by_spki_sha256(spki) {
            Ok(Some(owner)) => state_machine::SpkiOwnership::OwnedBy(owner),
            Ok(None) => state_machine::SpkiOwnership::Unowned,
            Err(e) => {
                tracing::error!("Failed to check SPKI ownership during pairing v3: {e}");
                state_machine::SpkiOwnership::LookupFailed
            }
        }
    }

    /// Returns `true` when `peer_app_instance_id` is already ratcheted to Protocol v4 TLS (or if
    /// reading transport security fails, failing closed so ratcheted peers can never downgrade).
    pub(super) fn is_ratcheted_v4_peer(&self, peer_app_instance_id: &str) -> bool {
        match self
            .secure_store
            .peer_min_transport_version(peer_app_instance_id)
        {
            Ok(min_version) => min_version >= crate::net::sync_api::MAX_TRANSPORT_VERSION,
            Err(e) => {
                tracing::error!(
                    peer = %peer_app_instance_id,
                    "Failed to read transport ratchet during pairing v3; failing closed: {e}"
                );
                true
            }
        }
    }
}

/// Runs until the session leaves the PIN states, its runtime is cleaned up (which aborts this
/// task), or the service is dropped.
impl Drop for PairingProtocolV3Service {
    /// Background tasks hold only `Weak` references; abort them so none outlives the service.
    fn drop(&mut self) {
        for runtime in lock(&self.acceptor_runtimes).values() {
            if let Some(task) = lock(&runtime.rotation_task).take() {
                task.abort();
            }
        }
        if let Some(task) = lock(&self.maintenance_task).take() {
            task.abort();
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn short_id(session_id: &str) -> &str {
    session_id.get(..8).unwrap_or(session_id)
}
