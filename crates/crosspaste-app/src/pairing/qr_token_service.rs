//! Pairing Code QR token service supporting both legacy v1 Base64 QR payloads and Pairing v3
//! `crosspaste://pair?v=1&...` URI payloads (see `docs/pairing-v3-qr-uri.md`).
//!
//! While active (the Pairing Code page is visible), each 30-second rotation generates:
//! - a 6-digit legacy bearer token (`0..1_000_000`) for backward-compatible `POST /sync/trust`
//!   only when rendering [`QrPayloadFormat::LegacyBase64`] (disabled in
//!   [`QrPayloadFormat::PairingV3Uri`] mode so no undisplayed 6-digit token is accepted);
//! - an 8-byte `qr_token_id` (`qid`) and a 128-bit CSPRNG `qr_secret` (`s`, 22-char Base64URL)
//!   backing `POST /sync/pairing/v3/qr/intent` (SPAKE2/P-256 + optional TLS v4 SPKI pinning).
//!
//! Normal 30-second rotations move the outgoing slot into a short 5-second `grace_slot` so scans
//! near the countdown boundary succeed without spurious failures. Completing a QR-v3 commit or
//! exhausting a slot's proof-failure threshold immediately drops the slot without grace, records
//! its `qr_token_id` in the bounded revocation set for the current generation, and rotates a fresh
//! QR code. Stopping the service immediately clears and zeroizes all slots, bumps the generation,
//! and clears the revocation set.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::net::qr_uri::{
    QR_SECRET_RAW_LEN, QR_SIGN_KEY_FP_LEN, QR_TOKEN_ID_LEN, QR_URI_VERSION_V1, QrPairingUriV1,
    encode_qr_secret, normalize_qr_platform, select_qr_hosts, truncate_qr_device_name,
};
use crosspaste_core::net::{qr_code, qr_uri};
use crosspaste_crypto::SpkiSha256;
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::net::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::pairing::{Clock, lock};

/// Kotlin `AppTokenService` rotates the QR token every `100 * 300ms = 30s`.
pub const QR_TOKEN_LIFETIME_MILLIS: i64 = 30 * 1000;

/// Short post-rotation grace window so scans initiated in the final seconds of a 30s QR window
/// still succeed across the boundary.
pub const QR_GRACE_MILLIS: i64 = 5 * 1000;

/// Consecutive QR-v3 proof failures against one QR slot before it is rotated immediately.
pub const MAX_QR_SLOT_PROOF_FAILURES: u32 = 3;

/// Maximum number of explicitly revoked `qr_token_id` entries retained for the active
/// `QrTokenService` generation (FIFO eviction prevents unbounded growth while covering every
/// concurrent session within the 60-second QR session TTL).
const MAX_REVOKED_QR_TOKENS: usize = 256;

/// Environment variable allowing developers/testers to opt into `crosspaste://pair?v=1&...`
/// QR output during Phase 1 (`CROSSPASTE_QR_FORMAT=uri`). Default stays `LegacyBase64`.
pub const ENV_QR_FORMAT: &str = "CROSSPASTE_QR_FORMAT";

/// Wire format rendered into the Pairing Code screen's QR bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QrPayloadFormat {
    /// Phase 1 default: legacy rotated Base64 `SyncInfo` + 6-digit token (100% compatible with
    /// older mobile clients).
    #[default]
    LegacyBase64,
    /// Phase 2 target (opt-in during Phase 1): `crosspaste://pair?v=1&...` Pairing v3 URI.
    PairingV3Uri,
}

impl QrPayloadFormat {
    /// Reads `CROSSPASTE_QR_FORMAT` (`"uri"` -> `PairingV3Uri`, otherwise `LegacyBase64`).
    pub fn from_env() -> Self {
        match std::env::var(ENV_QR_FORMAT).ok().as_deref() {
            Some("uri") => Self::PairingV3Uri,
            _ => Self::LegacyBase64,
        }
    }
}

/// Observable snapshot of the Pairing Code QR token state for UI shells.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QrTokenState {
    pub active: bool,
    pub payload: Option<String>,
    pub expires_at: i64,
}

/// Why an active or in-flight QR-v3 session is no longer permitted to proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrSessionDenial {
    /// The local Pairing Code QR screen is currently closed.
    Inactive,
    /// The QR slot was explicitly revoked (commit consumption or repeated proof failures) or
    /// belongs to an earlier `QrTokenService` generation.
    SlotInvalidated,
}

/// Active QR-v3 secret snapshot returned to `PairingProtocolV3Service` when matching an inbound
/// `POST /sync/pairing/v3/qr/intent`.
#[derive(Clone)]
pub struct ActiveQrSecret {
    pub qr_token_id: [u8; QR_TOKEN_ID_LEN],
    pub secret: Zeroizing<String>,
    pub tls_spki_bound: bool,
    pub expires_at: i64,
    pub expires_at_mono: tokio::time::Instant,
    pub generation: u64,
}

struct QrSlot {
    legacy_token: Option<i32>,
    qr_token_id: [u8; QR_TOKEN_ID_LEN],
    qr_secret: Zeroizing<String>,
    tls_spki_bound: bool,
    expires_at: i64,
    expires_at_mono: tokio::time::Instant,
    grace_until_mono: Option<tokio::time::Instant>,
    qr_uri: Option<String>,
}

impl QrSlot {
    fn to_active_secret(&self, generation: u64) -> ActiveQrSecret {
        ActiveQrSecret {
            qr_token_id: self.qr_token_id,
            secret: self.qr_secret.clone(),
            tls_spki_bound: self.tls_spki_bound,
            expires_at: self.expires_at,
            expires_at_mono: self.expires_at_mono,
            generation,
        }
    }
}

#[derive(Default)]
struct BoundedTokenSet {
    order: VecDeque<[u8; QR_TOKEN_ID_LEN]>,
    set: HashSet<[u8; QR_TOKEN_ID_LEN]>,
}

impl BoundedTokenSet {
    fn contains(&self, token_id: &[u8; QR_TOKEN_ID_LEN]) -> bool {
        self.set.contains(token_id)
    }

    fn insert(&mut self, token_id: [u8; QR_TOKEN_ID_LEN]) {
        if !self.set.insert(token_id) {
            return;
        }
        if self.order.len() >= MAX_REVOKED_QR_TOKENS
            && let Some(evicted) = self.order.pop_front()
        {
            self.set.remove(&evicted);
        }
        self.order.push_back(token_id);
    }

    fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
    }
}

#[derive(Default)]
struct BoundedFailureMap {
    order: VecDeque<[u8; QR_TOKEN_ID_LEN]>,
    counts: HashMap<[u8; QR_TOKEN_ID_LEN], u32>,
}

impl BoundedFailureMap {
    fn get(&self, token_id: &[u8; QR_TOKEN_ID_LEN]) -> u32 {
        self.counts.get(token_id).copied().unwrap_or(0)
    }

    fn increment(&mut self, token_id: [u8; QR_TOKEN_ID_LEN]) -> u32 {
        if let Some(count) = self.counts.get_mut(&token_id) {
            *count = count.saturating_add(1);
            return *count;
        }
        if self.order.len() >= MAX_REVOKED_QR_TOKENS
            && let Some(evicted) = self.order.pop_front()
        {
            self.counts.remove(&evicted);
        }
        self.order.push_back(token_id);
        self.counts.insert(token_id, 1);
        1
    }

    fn remove(&mut self, token_id: &[u8; QR_TOKEN_ID_LEN]) {
        if self.counts.remove(token_id).is_some()
            && let Some(pos) = self.order.iter().position(|id| id == token_id)
        {
            self.order.remove(pos);
        }
    }

    fn clear(&mut self) {
        self.order.clear();
        self.counts.clear();
    }
}

#[derive(Default)]
struct Inner {
    active: bool,
    current_slot: Option<QrSlot>,
    grace_slot: Option<QrSlot>,
    revoked_qr_tokens: BoundedTokenSet,
    proof_failures: BoundedFailureMap,
    generation: u64,
    rotation_task: Option<JoinHandle<()>>,
}

impl Inner {
    fn check_qr_session_permit(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> Result<(), QrSessionDenial> {
        if !self.active {
            return Err(QrSessionDenial::Inactive);
        }
        if self.generation != generation || self.revoked_qr_tokens.contains(qr_token_id) {
            return Err(QrSessionDenial::SlotInvalidated);
        }
        Ok(())
    }

    fn revoke_and_clear_slot(&mut self, qr_token_id: &[u8; QR_TOKEN_ID_LEN]) -> bool {
        self.proof_failures.remove(qr_token_id);
        if self.active {
            self.revoked_qr_tokens.insert(*qr_token_id);
        }
        let mut nudge = false;
        if self
            .current_slot
            .as_ref()
            .is_some_and(|slot| slot.qr_token_id == *qr_token_id)
        {
            self.current_slot = None;
            nudge = self.active;
        }
        if self
            .grace_slot
            .as_ref()
            .is_some_and(|slot| slot.qr_token_id == *qr_token_id)
        {
            self.grace_slot = None;
        }
        nudge
    }

    fn record_qr_proof_failure(
        &mut self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> (bool, bool) {
        if !self.active
            || self.generation != generation
            || self.revoked_qr_tokens.contains(qr_token_id)
        {
            return (false, false);
        }
        let failures = self.proof_failures.increment(*qr_token_id);
        if failures >= MAX_QR_SLOT_PROOF_FAILURES {
            let should_nudge = self.revoke_and_clear_slot(qr_token_id);
            return (true, should_nudge);
        }
        (false, false)
    }
}

pub struct QrTokenService {
    network_interface_service: Arc<NetworkInterfaceService>,
    sync_info_factory: Arc<SyncInfoFactory>,
    local_tls_spki_sha256: Option<SpkiSha256>,
    local_sign_key_fingerprint: Option<[u8; QR_SIGN_KEY_FP_LEN]>,
    payload_format: QrPayloadFormat,
    lifetime_millis: i64,
    grace_millis: i64,
    clock: Clock,
    rotation_nudge: Arc<Notify>,
    inner: Mutex<Inner>,
    state_tx: watch::Sender<QrTokenState>,
}

impl QrTokenService {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        clock: Clock,
    ) -> Self {
        Self::with_lifetime(
            network_interface_service,
            sync_info_factory,
            QR_TOKEN_LIFETIME_MILLIS,
            clock,
        )
    }

    pub fn with_lifetime(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        lifetime_millis: i64,
        clock: Clock,
    ) -> Self {
        let (state_tx, _) = watch::channel(QrTokenState::default());
        Self {
            network_interface_service,
            sync_info_factory,
            local_tls_spki_sha256: None,
            local_sign_key_fingerprint: None,
            payload_format: QrPayloadFormat::default(),
            lifetime_millis: lifetime_millis.max(1),
            grace_millis: QR_GRACE_MILLIS,
            clock,
            rotation_nudge: Arc::new(Notify::new()),
            inner: Mutex::new(Inner::default()),
            state_tx,
        }
    }

    /// Attaches this device's TLS certificate SPKI SHA-256 fingerprint to generated QR payloads
    /// (`SyncInfo.appInfo.tlsCertSpkiSha256` and URI `t`) so v4 scanners pin the server
    /// certificate on first contact.
    pub fn with_tls_spki_sha256(mut self, spki_sha256: SpkiSha256) -> Self {
        self.local_tls_spki_sha256 = Some(spki_sha256);
        self
    }

    /// Attaches the full 32-byte SHA-256 fingerprint of this device's long-term signing public
    /// key so generated `crosspaste://pair?v=1&...` URIs include `k`.
    pub fn with_sign_key_fingerprint(mut self, fingerprint: [u8; QR_SIGN_KEY_FP_LEN]) -> Self {
        self.local_sign_key_fingerprint = Some(fingerprint);
        self
    }

    /// Selects the wire format rendered into [`QrTokenState::payload`].
    pub fn with_payload_format(mut self, format: QrPayloadFormat) -> Self {
        self.payload_format = format;
        self
    }

    /// Overrides the post-rotation grace window (defaults to [`QR_GRACE_MILLIS`]).
    pub fn with_grace_millis(mut self, grace_millis: i64) -> Self {
        self.grace_millis = grace_millis.max(0);
        self
    }

    pub fn subscribe(&self) -> watch::Receiver<QrTokenState> {
        self.state_tx.subscribe()
    }

    pub fn current_state(&self) -> QrTokenState {
        self.state_tx.borrow().clone()
    }

    /// Returns whether the local Pairing Code QR screen is currently active.
    pub fn is_active(&self) -> bool {
        lock(&self.inner).active
    }

    /// Returns the active slot's `crosspaste://pair?v=1&...` URI when available (even when the
    /// rendered bitmap format is still [`QrPayloadFormat::LegacyBase64`]).
    pub fn current_qr_uri(&self) -> Option<String> {
        let inner = lock(&self.inner);
        if !inner.active {
            return None;
        }
        let now = tokio::time::Instant::now();
        inner
            .current_slot
            .as_ref()
            .filter(|slot| now <= slot.expires_at_mono)
            .and_then(|slot| slot.qr_uri.clone())
    }

    #[cfg(test)]
    pub(crate) fn current_qr_slot_for_test(&self) -> Option<ActiveQrSecret> {
        let inner = lock(&self.inner);
        if !inner.active {
            return None;
        }
        let generation = inner.generation;
        let now = tokio::time::Instant::now();
        inner
            .current_slot
            .as_ref()
            .filter(|slot| now <= slot.expires_at_mono)
            .map(|slot| slot.to_active_secret(generation))
    }

    /// True only when an active QR session is open, not expired, rendering
    /// [`QrPayloadFormat::LegacyBase64`], and `candidate` equals the currently displayed 6-digit
    /// legacy bearer token (Kotlin `AppTokenService.sameToken`). Always returns `false` in
    /// [`QrPayloadFormat::PairingV3Uri`] mode where no 6-digit token is shown.
    ///
    /// Checks expiry against the same monotonic [`tokio::time::Instant`] deadline used by the
    /// rotation loop so wall-clock jumps cannot prematurely reject a displayed QR code.
    pub fn same_token(&self, candidate: i32) -> bool {
        let inner = lock(&self.inner);
        let now = tokio::time::Instant::now();
        inner.active
            && inner.current_slot.as_ref().is_some_and(|slot| {
                slot.legacy_token == Some(candidate) && now <= slot.expires_at_mono
            })
    }

    /// Returns whether a QR-v3 session created for `(qr_token_id, generation)` is still permitted
    /// to create, prove, or enter commit: the QR view must still be open on the same `generation`
    /// and `qr_token_id` must not have been explicitly revoked by a commit or repeated proof
    /// failures. Normal 30s+5s natural expiry does not revoke already-opened sessions.
    pub fn is_qr_session_permitted(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> bool {
        self.check_qr_session_permit(qr_token_id, generation)
            .is_ok()
    }

    /// Like [`Self::is_qr_session_permitted`], returning the reason for denial so callers can map
    /// closed QR views (`Inactive`) separately from revoked/superseded slots (`SlotInvalidated`).
    pub fn check_qr_session_permit(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> Result<(), QrSessionDenial> {
        lock(&self.inner).check_qr_session_permit(qr_token_id, generation)
    }

    /// Atomically verifies that `(qr_token_id, generation)` is permitted and claims single-use
    /// commit ownership of `qr_token_id`, immediately revoking the slot so no second concurrent
    /// `PeerConfirmed` session for the same `qr_token_id` can also enter `Committing`.
    pub fn try_claim_qr_commit(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> Result<(), QrSessionDenial> {
        let should_nudge = {
            let mut inner = lock(&self.inner);
            inner.check_qr_session_permit(qr_token_id, generation)?;
            inner.revoke_and_clear_slot(qr_token_id)
        };
        if should_nudge {
            self.rotation_nudge.notify_one();
        }
        Ok(())
    }

    /// Looks up the active QR-v3 secret for `qr_token_id` across the current slot and the short
    /// post-rotation grace slot. Returns `None` whenever the QR view is closed or the slot has
    /// expired, been consumed, or exceeded its failure threshold.
    pub fn lookup_qr_secret(&self, qr_token_id: &[u8; QR_TOKEN_ID_LEN]) -> Option<ActiveQrSecret> {
        let mut inner = lock(&self.inner);
        if !inner.active || inner.revoked_qr_tokens.contains(qr_token_id) {
            return None;
        }
        let generation = inner.generation;
        let now = tokio::time::Instant::now();
        let grace = Duration::from_millis(self.grace_millis as u64);
        // Accept `current_slot` through its grace deadline so scans arriving after
        // `expires_at_mono` but before the background task finishes building and publishing the
        // next slot do not hit a brief blackout gap before `previous` moves into `grace_slot`.
        if let Some(slot) = &inner.current_slot
            && slot.qr_token_id == *qr_token_id
            && slot
                .expires_at_mono
                .checked_add(grace)
                .is_none_or(|until| now <= until)
        {
            return Some(slot.to_active_secret(generation));
        }
        let grace_valid = inner
            .grace_slot
            .as_ref()
            .is_some_and(|slot| slot.grace_until_mono.is_some_and(|until| now <= until));
        if !grace_valid {
            inner.grace_slot = None;
            return None;
        }
        inner
            .grace_slot
            .as_ref()
            .filter(|slot| slot.qr_token_id == *qr_token_id)
            .map(|slot| slot.to_active_secret(generation))
    }

    /// Records a failed QR-v3 proof against `qr_token_id` in the active generation. Once
    /// [`MAX_QR_SLOT_PROOF_FAILURES`] is reached, drops the slot without grace (if still present),
    /// records `qr_token_id` as revoked for the active generation, and rotates a fresh QR code
    /// immediately if the active slot was cleared.
    ///
    /// Failure counts are stored independently of `current_slot`/`grace_slot` so in-flight
    /// sessions whose proof window outlives the 5-second `grace_slot` still enforce the 3-failure
    /// revocation threshold. Returns `true` when `qr_token_id` was invalidated by this failure.
    pub fn record_qr_proof_failure(&self, qr_token_id: &[u8; QR_TOKEN_ID_LEN]) -> bool {
        let (invalidated, should_nudge) = {
            let mut inner = lock(&self.inner);
            let generation = inner.generation;
            inner.record_qr_proof_failure(qr_token_id, generation)
        };
        if should_nudge {
            self.rotation_nudge.notify_one();
        }
        invalidated
    }

    /// Generation-scoped variant of [`Self::record_qr_proof_failure`] used by sessions that
    /// captured `qr_generation` at creation time so a stale-generation failure cannot pollute a
    /// restarted QR screen's failure counters.
    pub fn record_qr_proof_failure_for_generation(
        &self,
        qr_token_id: &[u8; QR_TOKEN_ID_LEN],
        generation: u64,
    ) -> bool {
        let (invalidated, should_nudge) = {
            let mut inner = lock(&self.inner);
            inner.record_qr_proof_failure(qr_token_id, generation)
        };
        if should_nudge {
            self.rotation_nudge.notify_one();
        }
        invalidated
    }

    /// Invalidates `qr_token_id` immediately after a successful QR-v3 commit and forces an
    /// immediate rotation to a fresh QR code so bystanders cannot reuse the just-paired frame.
    pub fn consume_and_rotate(&self, qr_token_id: &[u8; QR_TOKEN_ID_LEN]) {
        let should_nudge = {
            let mut inner = lock(&self.inner);
            inner.revoke_and_clear_slot(qr_token_id)
        };
        if should_nudge {
            self.rotation_nudge.notify_one();
        }
    }

    /// Starts (or keeps running) QR token generation and 30-second rotation while the Pairing Code
    /// screen is visible. Idempotent when already active.
    pub fn start(self: &Arc<Self>, runtime: &Handle) {
        let generation = {
            let mut inner = lock(&self.inner);
            if inner.active {
                return;
            }
            inner.active = true;
            inner.current_slot = None;
            inner.grace_slot = None;
            inner.revoked_qr_tokens.clear();
            inner.proof_failures.clear();
            inner.generation = inner.generation.wrapping_add(1);
            if let Some(old_task) = inner.rotation_task.take() {
                old_task.abort();
            }
            inner.generation
        };

        // Mark active immediately (payload None -> UI shows LoadingSpinner until SyncInfo builds).
        self.state_tx.send_replace(QrTokenState {
            active: true,
            payload: None,
            expires_at: 0,
        });

        let weak = Arc::downgrade(self);
        let lifetime = Duration::from_millis(self.lifetime_millis as u64);
        let grace = Duration::from_millis(self.grace_millis as u64);
        let nudge = self.rotation_nudge.clone();
        let task = runtime.spawn(async move {
            loop {
                let Some(service) = weak.upgrade() else {
                    break;
                };
                let legacy_token = match service.payload_format {
                    QrPayloadFormat::LegacyBase64 => Some(random_six_digit_token()),
                    QrPayloadFormat::PairingV3Uri => None,
                };
                let qr_token_id = random_qr_token_id();
                let qr_secret = random_qr_secret();
                let selected_interfaces = service
                    .network_interface_service
                    .get_current_use_network_interfaces();
                let host_info_list = selected_interfaces
                    .iter()
                    .map(NetworkInterfaceInfo::to_host_info)
                    .collect();
                let mut sync_info = service
                    .sync_info_factory
                    .create_sync_info(host_info_list)
                    .await;
                if let Some(spki) = service.local_tls_spki_sha256 {
                    sync_info.app_info.tls_cert_spki_sha256 = Some(spki.to_vec());
                }

                // When discovery is off, `get_current_use_network_interfaces()` is intentionally
                // empty for legacy mDNS/SyncInfo advertisements, so fall back to live interfaces
                // for the explicit in-person QR URI (mirroring `SyncInfoAdvertiser`).
                let qr_host_candidates: Vec<String> = if selected_interfaces.is_empty() {
                    service
                        .network_interface_service
                        .get_sorted_network_interface_info()
                        .into_iter()
                        .map(|info| info.host_address)
                        .collect()
                } else {
                    selected_interfaces
                        .into_iter()
                        .map(|info| info.host_address)
                        .collect()
                };
                let qr_uri = service.build_qr_uri(
                    &sync_info,
                    &qr_host_candidates,
                    qr_token_id,
                    &qr_secret,
                );
                let payload = match service.payload_format {
                    QrPayloadFormat::LegacyBase64 => {
                        let token =
                            legacy_token.expect("legacy QR payload format always sets token");
                        match qr_code::encode(&sync_info, token) {
                            Ok(payload) => payload,
                            Err(e) => {
                                tracing::error!("Failed to encode legacy pairing QR payload: {e}");
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                continue;
                            }
                        }
                    }
                    QrPayloadFormat::PairingV3Uri => match qr_uri.clone() {
                        Some(uri) => uri,
                        None => {
                            tracing::debug!(
                                "Deferring Pairing v3 QR URI emission until routable interface/port is ready"
                            );
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            continue;
                        }
                    },
                };

                let published = {
                    let mut inner = lock(&service.inner);
                    if !inner.active || inner.generation != generation {
                        None
                    } else {
                        let now_mono = tokio::time::Instant::now();
                        let deadline = now_mono + lifetime;
                        // Only normal timer rotations transition the previous unconsumed slot
                        // into the short grace slot, and only if rotation completed before the
                        // slot already aged past `expires_at_mono + grace` (so an expired slot
                        // never resurrects after returning `None`). Consumed or
                        // failure-invalidated slots were already cleared from `current_slot`
                        // before nudging.
                        if let Some(mut previous) = inner.current_slot.take() {
                            let still_within_grace = previous
                                .expires_at_mono
                                .checked_add(grace)
                                .is_none_or(|until| now_mono <= until);
                            if service.grace_millis > 0
                                && still_within_grace
                                && !inner.revoked_qr_tokens.contains(&previous.qr_token_id)
                                && inner.proof_failures.get(&previous.qr_token_id)
                                    < MAX_QR_SLOT_PROOF_FAILURES
                            {
                                previous.grace_until_mono = now_mono.checked_add(grace);
                                inner.grace_slot = Some(previous);
                            } else {
                                inner.grace_slot = None;
                            }
                        } else {
                            // Expire any stale grace slot while rotating after invalidation.
                            if inner.grace_slot.as_ref().is_some_and(|slot| {
                                !slot.grace_until_mono.is_some_and(|until| now_mono <= until)
                            }) {
                                inner.grace_slot = None;
                            }
                        }

                        let expires_at = (service.clock)().saturating_add(service.lifetime_millis);
                        inner.current_slot = Some(QrSlot {
                            legacy_token,
                            qr_token_id,
                            qr_secret,
                            tls_spki_bound: service.local_tls_spki_sha256.is_some(),
                            expires_at,
                            expires_at_mono: deadline,
                            grace_until_mono: None,
                            qr_uri,
                        });
                        Some((
                            deadline,
                            QrTokenState {
                                active: true,
                                payload: Some(payload),
                                expires_at,
                            },
                        ))
                    }
                };

                let Some((deadline, next_state)) = published else {
                    break;
                };
                service.state_tx.send_replace(next_state);
                drop(service);

                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline) => break,
                        () = nudge.notified() => {
                            let Some(service) = weak.upgrade() else {
                                return;
                            };
                            let should_rotate_now = {
                                let inner = lock(&service.inner);
                                !inner.active
                                    || inner.generation != generation
                                    || inner.current_slot.is_none()
                            };
                            if should_rotate_now {
                                break;
                            }
                        }
                    }
                }
            }
        });

        let mut inner = lock(&self.inner);
        if inner.active && inner.generation == generation {
            inner.rotation_task = Some(task);
        } else {
            task.abort();
        }
    }

    /// Stops QR token rotation and invalidates all active and grace QR secrets immediately.
    pub fn stop(&self) {
        let task = {
            let mut inner = lock(&self.inner);
            inner.active = false;
            inner.current_slot = None;
            inner.grace_slot = None;
            inner.revoked_qr_tokens.clear();
            inner.proof_failures.clear();
            inner.generation = inner.generation.wrapping_add(1);
            inner.rotation_task.take()
        };
        if let Some(task) = task {
            task.abort();
        }
        self.state_tx.send_replace(QrTokenState::default());
    }

    fn build_qr_uri(
        &self,
        sync_info: &crosspaste_core::dto::sync::SyncInfo,
        host_candidates: &[String],
        qr_token_id: [u8; QR_TOKEN_ID_LEN],
        qr_secret: &Zeroizing<String>,
    ) -> Option<String> {
        let sign_key_fingerprint = self.local_sign_key_fingerprint?;
        let port = u16::try_from(sync_info.endpoint_info.port)
            .ok()
            .filter(|&p| p > 0)?;
        let hosts = select_qr_hosts(host_candidates.iter().map(String::as_str));
        if hosts.is_empty() {
            return None;
        }
        let uri = QrPairingUriV1 {
            version: QR_URI_VERSION_V1,
            app_instance_id: sync_info.app_info.app_instance_id.clone(),
            port,
            hosts,
            qr_token_id,
            qr_secret: (**qr_secret).clone(),
            sign_key_fingerprint,
            tls_spki_sha256: self.local_tls_spki_sha256,
            device_name: truncate_qr_device_name(&sync_info.endpoint_info.device_name),
            platform: normalize_qr_platform(&sync_info.endpoint_info.platform.name)
                .map(str::to_owned),
        };
        qr_uri::encode(&uri).ok()
    }
}

impl Drop for QrTokenService {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.inner).rotation_task.take() {
            task.abort();
        }
    }
}

/// Cryptographically uniform 6-digit integer in `0..1_000_000` via rejection sampling.
fn random_six_digit_token() -> i32 {
    const RANGE: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - (u32::MAX % RANGE);
    loop {
        let bytes = crosspaste_crypto::random_bytes(4);
        let value = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if value < LIMIT {
            return (value % RANGE) as i32;
        }
    }
}

fn random_qr_token_id() -> [u8; QR_TOKEN_ID_LEN] {
    let bytes = crosspaste_crypto::random_bytes(QR_TOKEN_ID_LEN);
    bytes
        .try_into()
        .expect("random_bytes returned exact QR_TOKEN_ID_LEN bytes")
}

fn random_qr_secret() -> Zeroizing<String> {
    let raw = Zeroizing::new(crosspaste_crypto::random_bytes(QR_SECRET_RAW_LEN));
    let arr: [u8; QR_SECRET_RAW_LEN] = raw
        .as_slice()
        .try_into()
        .expect("random_bytes returned exact QR_SECRET_RAW_LEN bytes");
    Zeroizing::new(encode_qr_secret(&arr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_info_factory::create_app_info;
    use crate::endpoint_info_factory::EndpointInfoFactory;
    use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceInfo};
    use crate::pairing::system_clock;
    use crosspaste_core::platform::Platform;

    fn test_service(lifetime_millis: i64) -> (Arc<QrTokenService>, watch::Sender<u16>) {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(
                interfaces,
                sync_info_factory,
                lifetime_millis,
                system_clock(),
            )
            .with_sign_key_fingerprint([0xAB; 32])
            .with_tls_spki_sha256([0xCD; 32]),
        );
        (service, port_tx)
    }

    async fn wait_for_payload(rx: &mut watch::Receiver<QrTokenState>) -> QrTokenState {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() {
                    return current;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("QR payload emitted")
    }

    async fn wait_for_qr_slot(
        service: &QrTokenService,
        rx: &mut watch::Receiver<QrTokenState>,
        previous: Option<[u8; QR_TOKEN_ID_LEN]>,
    ) -> ActiveQrSecret {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(slot) = service.current_qr_slot_for_test()
                    && previous.is_none_or(|prev| slot.qr_token_id != prev)
                {
                    return slot;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("active QR slot")
    }

    #[tokio::test]
    async fn inactive_service_rejects_every_token_and_start_emits_decodable_qr() {
        let (service, _port_tx) = test_service(30_000);
        assert!(!service.same_token(0));
        assert!(!service.same_token(123_456));
        assert!(service.lookup_qr_secret(&[0; 8]).is_none());

        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let state = wait_for_payload(&mut rx).await;

        assert!(state.active);
        assert!(state.expires_at > 0);
        // Phase 1 default stays legacy Base64 while simultaneously serving QR-v3 URI secret.
        let payload = state.payload.as_deref().unwrap();
        let (sync_info, token) = qr_code::decode(payload).expect("valid Kotlin QR payload");
        assert_eq!(sync_info.app_info.app_instance_id, "local-id");
        assert_eq!(sync_info.endpoint_info.port, 54321);
        assert_eq!(sync_info.endpoint_info.host_info_list.len(), 1);
        assert_eq!(
            sync_info.endpoint_info.host_info_list[0].host_address,
            "192.168.1.42"
        );
        assert!((0..1_000_000).contains(&token));
        assert!(service.same_token(token));
        assert!(!service.same_token((token + 1) % 1_000_000));

        let qr_uri_str = service.current_qr_uri().expect("QR URI built");
        let parsed = qr_uri::decode(&qr_uri_str).expect("valid crosspaste://pair URI");
        assert_eq!(parsed.app_instance_id, "local-id");
        assert_eq!(parsed.port, 54321);
        assert_eq!(parsed.hosts, vec!["192.168.1.42"]);
        assert_eq!(parsed.sign_key_fingerprint, [0xAB; 32]);
        assert_eq!(parsed.tls_spki_sha256, Some([0xCD; 32]));
        let looked_up = service
            .lookup_qr_secret(&parsed.qr_token_id)
            .expect("active QR-v3 secret");
        assert_eq!(*looked_up.secret, parsed.qr_secret);
        assert!(looked_up.tls_spki_bound);

        service.stop();
        assert!(!service.same_token(token));
        assert!(service.lookup_qr_secret(&parsed.qr_token_id).is_none());
        assert_eq!(service.current_state(), QrTokenState::default());
    }

    #[tokio::test]
    async fn uri_format_mode_emits_crosspaste_uri_and_rotates_with_grace_window() {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(interfaces, sync_info_factory, 80, system_clock())
                .with_grace_millis(500)
                .with_sign_key_fingerprint([0x11; 32])
                .with_tls_spki_sha256([0x22; 32])
                .with_payload_format(QrPayloadFormat::PairingV3Uri),
        );

        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let first = wait_for_payload(&mut rx).await;
        let first_uri = qr_uri::decode(first.payload.as_deref().unwrap()).unwrap();

        let second = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                rx.changed().await.unwrap();
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() && current.payload != first.payload {
                    return current;
                }
            }
        })
        .await
        .expect("rotated QR URI");
        let second_uri = qr_uri::decode(second.payload.as_deref().unwrap()).unwrap();
        assert_ne!(first_uri.qr_token_id, second_uri.qr_token_id);

        // Previous slot stays resolvable during the short grace window.
        assert!(service.lookup_qr_secret(&first_uri.qr_token_id).is_some());
        assert!(service.lookup_qr_secret(&second_uri.qr_token_id).is_some());

        // Consuming the active slot rotates immediately and leaves NO grace for it.
        service.consume_and_rotate(&second_uri.qr_token_id);
        assert!(service.lookup_qr_secret(&second_uri.qr_token_id).is_none());

        let third = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() && current.payload != second.payload {
                    return current;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("post-consume rotated QR URI");
        let third_uri = qr_uri::decode(third.payload.as_deref().unwrap()).unwrap();
        assert_ne!(third_uri.qr_token_id, second_uri.qr_token_id);
        assert!(service.lookup_qr_secret(&second_uri.qr_token_id).is_none());

        // Reaching MAX_QR_SLOT_PROOF_FAILURES invalidates the slot immediately without grace.
        assert!(!service.record_qr_proof_failure(&third_uri.qr_token_id));
        assert!(!service.record_qr_proof_failure(&third_uri.qr_token_id));
        assert!(service.record_qr_proof_failure(&third_uri.qr_token_id));
        assert!(service.lookup_qr_secret(&third_uri.qr_token_id).is_none());

        service.stop();
    }

    #[tokio::test]
    async fn rotates_token_and_payload_after_lifetime() {
        let (service, _port_tx) = test_service(60);
        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let first = wait_for_payload(&mut rx).await;

        let second = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                rx.changed().await.unwrap();
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() && current.expires_at > first.expires_at {
                    return current;
                }
            }
        })
        .await
        .expect("rotated QR payload");

        let (_, second_token) = qr_code::decode(second.payload.as_deref().unwrap()).unwrap();
        assert!(service.same_token(second_token));
        service.stop();
    }

    #[tokio::test]
    async fn wall_clock_forward_jump_does_not_invalidate_active_qr_token() {
        let wall_clock = crate::pairing::test_clock::ManualClock::default();
        wall_clock.advance(1_700_000_000_000);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(QrTokenService::with_lifetime(
            interfaces,
            sync_info_factory,
            30_000,
            wall_clock.clock(),
        ));
        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let state = wait_for_payload(&mut rx).await;
        let (_, token) = qr_code::decode(state.payload.as_deref().unwrap()).unwrap();

        // Simulate a 10-hour forward wall-clock jump (NTP / timezone / manual adjustment).
        wall_clock.advance(10 * 60 * 60 * 1000);
        assert!(service.same_token(token));
        service.stop();
    }

    #[tokio::test]
    async fn uri_format_mode_emits_uri_when_discovery_is_disabled() {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: false,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(interfaces, sync_info_factory, 30_000, system_clock())
                .with_sign_key_fingerprint([0x55; 32])
                .with_tls_spki_sha256([0x66; 32])
                .with_payload_format(QrPayloadFormat::PairingV3Uri),
        );

        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let state = wait_for_payload(&mut rx).await;
        let parsed = qr_uri::decode(state.payload.as_deref().unwrap())
            .expect("discovery-off device must still emit Pairing v3 QR URI from live interfaces");
        assert_eq!(parsed.hosts, vec!["192.168.1.42"]);
        assert!(service.lookup_qr_secret(&parsed.qr_token_id).is_some());
        service.stop();
    }

    #[tokio::test]
    async fn uri_format_mode_never_issues_or_accepts_legacy_six_digit_token() {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(interfaces, sync_info_factory, 30_000, system_clock())
                .with_sign_key_fingerprint([0x55; 32])
                .with_tls_spki_sha256([0x66; 32])
                .with_payload_format(QrPayloadFormat::PairingV3Uri),
        );

        let mut rx = service.subscribe();
        service.start(&Handle::current());
        let state = wait_for_payload(&mut rx).await;
        assert!(qr_uri::decode(state.payload.as_deref().unwrap()).is_ok());

        // Internal slot must not allocate any 6-digit legacy token in PairingV3Uri mode.
        assert_eq!(
            lock(&service.inner)
                .current_slot
                .as_ref()
                .expect("active slot")
                .legacy_token,
            None
        );
        for candidate in [-1, 0, 1, 123_456, 654_321, 999_999] {
            assert!(
                !service.same_token(candidate),
                "PairingV3Uri mode must reject legacy token {candidate}"
            );
        }
        service.stop();
    }

    #[tokio::test]
    async fn session_permit_tracks_generation_explicit_revocations_and_grace_expiry() {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(interfaces, sync_info_factory, 70, system_clock())
                .with_grace_millis(40)
                .with_sign_key_fingerprint([0x33; 32]),
        );

        let mut rx = service.subscribe();
        service.start(&Handle::current());
        let first = wait_for_qr_slot(&service, &mut rx, None).await;
        assert!(service.is_qr_session_permitted(&first.qr_token_id, first.generation));

        // Wait until the first slot naturally rotates out and ages past its grace window.
        let _rotated = wait_for_qr_slot(&service, &mut rx, Some(first.qr_token_id)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if service.lookup_qr_secret(&first.qr_token_id).is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("first slot naturally expired");

        // Natural expiry does NOT revoke an already-opened session on the same generation.
        assert!(service.is_qr_session_permitted(&first.qr_token_id, first.generation));

        // Explicit `consume_and_rotate` revokes even an already-aged-out `qr_token_id`.
        service.consume_and_rotate(&first.qr_token_id);
        assert!(!service.is_qr_session_permitted(&first.qr_token_id, first.generation));
        assert_eq!(
            service.check_qr_session_permit(&first.qr_token_id, first.generation),
            Err(QrSessionDenial::SlotInvalidated)
        );

        // Reaching MAX_QR_SLOT_PROOF_FAILURES revokes the current slot.
        let current = wait_for_qr_slot(&service, &mut rx, Some(first.qr_token_id)).await;
        assert!(service.is_qr_session_permitted(&current.qr_token_id, current.generation));
        assert!(!service.record_qr_proof_failure(&current.qr_token_id));
        assert!(!service.record_qr_proof_failure(&current.qr_token_id));
        assert!(service.record_qr_proof_failure(&current.qr_token_id));
        assert!(!service.is_qr_session_permitted(&current.qr_token_id, current.generation));

        // Wait for fresh slot and verify single-winner `try_claim_qr_commit`.
        let claimable = wait_for_qr_slot(&service, &mut rx, Some(current.qr_token_id)).await;
        assert_eq!(
            service.try_claim_qr_commit(&claimable.qr_token_id, claimable.generation),
            Ok(())
        );
        assert_eq!(
            service.try_claim_qr_commit(&claimable.qr_token_id, claimable.generation),
            Err(QrSessionDenial::SlotInvalidated)
        );

        // `stop()` rejects with `Inactive`, and `stop()+start()` rejects old generation with
        // `SlotInvalidated` even though the service is active again.
        let pre_stop = wait_for_qr_slot(&service, &mut rx, Some(claimable.qr_token_id)).await;
        service.stop();
        assert_eq!(
            service.check_qr_session_permit(&pre_stop.qr_token_id, pre_stop.generation),
            Err(QrSessionDenial::Inactive)
        );

        service.start(&Handle::current());
        let post_restart = wait_for_qr_slot(&service, &mut rx, None).await;
        assert_ne!(post_restart.generation, pre_stop.generation);
        assert_eq!(
            service.check_qr_session_permit(&pre_stop.qr_token_id, pre_stop.generation),
            Err(QrSessionDenial::SlotInvalidated)
        );
        assert!(
            service.is_qr_session_permitted(&post_restart.qr_token_id, post_restart.generation)
        );

        service.stop();
    }

    #[test]
    fn bounded_token_set_evicts_oldest_entries_without_growing_unbounded() {
        let mut set = BoundedTokenSet::default();
        for i in 0..(MAX_REVOKED_QR_TOKENS as u64 + 16) {
            set.insert(i.to_be_bytes());
        }
        assert_eq!(set.order.len(), MAX_REVOKED_QR_TOKENS);
        assert_eq!(set.set.len(), MAX_REVOKED_QR_TOKENS);
        assert!(!set.contains(&0u64.to_be_bytes()));
        assert!(!set.contains(&15u64.to_be_bytes()));
        assert!(set.contains(&16u64.to_be_bytes()));
        assert!(set.contains(&(MAX_REVOKED_QR_TOKENS as u64 + 15).to_be_bytes()));
    }

    #[tokio::test]
    async fn proof_failures_persist_after_grace_slot_expiry_and_are_generation_scoped() {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                network_interfaces: Vec::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(
            QrTokenService::with_lifetime(interfaces, sync_info_factory, 70, system_clock())
                .with_grace_millis(40)
                .with_sign_key_fingerprint([0x44; 32]),
        );

        let mut rx = service.subscribe();
        service.start(&Handle::current());
        let first = wait_for_qr_slot(&service, &mut rx, None).await;

        // Record 2 proof failures while `first` is still active.
        assert!(
            !service.record_qr_proof_failure_for_generation(&first.qr_token_id, first.generation)
        );
        assert!(
            !service.record_qr_proof_failure_for_generation(&first.qr_token_id, first.generation)
        );

        // Wait until natural rotation + natural grace expiry clears `grace_slot`.
        let _rotated = wait_for_qr_slot(&service, &mut rx, Some(first.qr_token_id)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if service.lookup_qr_secret(&first.qr_token_id).is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("first slot expired past grace");
        let newer = wait_for_qr_slot(&service, &mut rx, Some(first.qr_token_id)).await;
        assert_ne!(newer.qr_token_id, first.qr_token_id);
        assert!(service.is_qr_session_permitted(&first.qr_token_id, first.generation));

        // The 3rd failure after `grace_slot` was discarded MUST still revoke `first` without
        // disturbing the newer active slot.
        assert!(
            service.record_qr_proof_failure_for_generation(&first.qr_token_id, first.generation)
        );
        assert!(!service.is_qr_session_permitted(&first.qr_token_id, first.generation));
        assert!(service.is_qr_session_permitted(&newer.qr_token_id, newer.generation));

        // After `stop()` + `start()`, failures recorded against an older generation are ignored.
        service.stop();
        service.start(&Handle::current());
        let restarted = wait_for_qr_slot(&service, &mut rx, None).await;
        assert_ne!(restarted.generation, newer.generation);
        assert!(
            !service
                .record_qr_proof_failure_for_generation(&restarted.qr_token_id, newer.generation)
        );
        assert!(service.is_qr_session_permitted(&restarted.qr_token_id, restarted.generation));

        service.stop();
    }

    #[tokio::test(start_paused = true)]
    async fn lookup_qr_secret_keeps_current_slot_valid_during_mid_rotation_grace_and_never_resurrects()
     {
        let (service, port_tx) = test_service(500);
        let service = Arc::new(
            Arc::try_unwrap(service)
                .ok()
                .expect("unique Arc")
                .with_grace_millis(80),
        );
        let mut rx = service.subscribe();
        service.start(&Handle::current());
        let slot1 = wait_for_qr_slot(&service, &mut rx, None).await;

        // Park the next rotation inside `create_sync_info().await` so `slot1` remains in
        // `current_slot` after its 500ms deadline expires.
        port_tx.send(0).unwrap();
        tokio::time::advance(Duration::from_millis(510)).await;
        assert!(service.current_qr_slot_for_test().is_none());
        // No blackout gap: `slot1` stays resolvable within `expires_at_mono + grace`.
        assert!(service.lookup_qr_secret(&slot1.qr_token_id).is_some());

        // Resume rotation within `slot1`'s grace window: `slot2` becomes active and `slot1`
        // transitions smoothly into `grace_slot` for a full 80ms after `slot2` appears.
        port_tx.send(54321).unwrap();
        let slot2 = wait_for_qr_slot(&service, &mut rx, Some(slot1.qr_token_id)).await;
        assert!(service.lookup_qr_secret(&slot1.qr_token_id).is_some());
        tokio::time::advance(Duration::from_millis(70)).await;
        assert!(service.lookup_qr_secret(&slot1.qr_token_id).is_some());
        tokio::time::advance(Duration::from_millis(20)).await;
        assert!(service.lookup_qr_secret(&slot1.qr_token_id).is_none());

        // Stall `slot2`'s rotation past `expires_at_mono + grace` (500ms + 80ms from `slot2`'s
        // publication): once `lookup_qr_secret(&slot2)` returns `None`, completing the delayed
        // rotation must NOT resurrect `slot2` into `grace_slot`.
        port_tx.send(0).unwrap();
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(service.current_qr_slot_for_test().is_none());
        assert!(service.lookup_qr_secret(&slot2.qr_token_id).is_none());

        port_tx.send(54321).unwrap();
        let slot3 = wait_for_qr_slot(&service, &mut rx, Some(slot2.qr_token_id)).await;
        assert!(service.lookup_qr_secret(&slot2.qr_token_id).is_none());
        assert!(service.lookup_qr_secret(&slot3.qr_token_id).is_some());
        service.stop();

        // With `grace_millis == 0`, expiry at `expires_at_mono` remains immediate.
        let (no_grace, no_grace_port_tx) = test_service(500);
        let no_grace = Arc::new(
            Arc::try_unwrap(no_grace)
                .ok()
                .expect("unique Arc")
                .with_grace_millis(0),
        );
        let mut no_grace_rx = no_grace.subscribe();
        no_grace.start(&Handle::current());
        let zero_grace_slot = wait_for_qr_slot(&no_grace, &mut no_grace_rx, None).await;
        no_grace_port_tx.send(0).unwrap();
        tokio::time::advance(Duration::from_millis(501)).await;
        assert!(
            no_grace
                .lookup_qr_secret(&zero_grace_slot.qr_token_id)
                .is_none()
        );
        no_grace.stop();
    }
}
