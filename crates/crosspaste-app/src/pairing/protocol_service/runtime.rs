use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};
use crosspaste_crypto::pairing::pin_generator::derive_pin;
use crosspaste_crypto::pairing::transcript_codec::{
    encode_offer_signature_payload, encode_pin_context, offer_hash,
};
use crosspaste_crypto::pairing::{
    PIN_SECRET_SIZE, PROTOCOL_VERSION, PakeContext, PakeError, PakeRole, Spake2Session,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::sign_data;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::state_machine::{RotationDecision, decide_rotation_step, should_continue_rotation};
use super::{PairingProtocolV3Service, short_id};
use crate::pairing::lock;
use crate::pairing::session_store::{NewGeneration, PairingRotateResult};

const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);
const TERMINAL_RETENTION_MILLIS: i64 = 5 * 60 * 1000;

pub(super) struct AcceptorRuntime {
    /// The exact signed offer of the current generation, replayed on intent retries. The lock
    /// also serializes generation publication (store rotation and offer replacement) against
    /// offer reads, so a retry never sees an offer older than the stored generation.
    pub(super) current_offer: tokio::sync::Mutex<PairingOfferV3>,
    /// Wakes the rotation task early, e.g. when a failed proof killed the generation.
    pub(super) rotation_nudge: Notify,
    pub(super) rotation_task: Mutex<Option<JoinHandle<()>>>,
}

/// One prepared PIN generation (Kotlin `GenerationMaterial`); dropping it destroys it.
pub(super) struct GenerationMaterial {
    pub(super) pin: Zeroizing<String>,
    pub(super) pake_session: Arc<Spake2Session>,
    pub(super) local_pake_share: Vec<u8>,
    pub(super) offer: PairingOfferV3,
    pub(super) offer_hash: Vec<u8>,
    pub(super) pin_expires_at: i64,
    pub(super) pin_expires_at_mono: i64,
}

impl GenerationMaterial {
    fn into_new_generation(self) -> (NewGeneration, PairingOfferV3) {
        (
            NewGeneration {
                pin: self.pin,
                pin_expires_at: self.pin_expires_at,
                pin_expires_at_mono: self.pin_expires_at_mono,
                pake_session: self.pake_session,
                local_pake_share: self.local_pake_share,
                offer_hash: self.offer_hash,
            },
            self.offer,
        )
    }
}

pub(super) struct InitiatorRuntime {
    /// Kept for a byte-identical resend: a changed intent would open a second session.
    pub(super) intent: PairingIntentV3,
    pub(super) intent_hash: [u8; 32],
}

impl PairingProtocolV3Service {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_generation(
        &self,
        session_id_bytes: &[u8],
        token_generation: i64,
        initiator_app_instance_id: &str,
        initiator_sign_public_key: &[u8],
        initiator_crypt_public_key: &[u8],
        intent_hash: &[u8],
        acceptor_nonce: &[u8],
        include_acceptor_tls_spki: bool,
    ) -> Result<GenerationMaterial, PakeError> {
        let key_pair = self.secure_store.secure_key_pair();
        let own_sign_public_key = key_pair.sign_public_key_bytes();
        let own_crypt_public_key = key_pair.crypt_public_key_bytes();
        let pin_context = encode_pin_context(
            session_id_bytes,
            token_generation,
            &self.app_info.app_instance_id,
            initiator_app_instance_id,
            &own_sign_public_key,
            &own_crypt_public_key,
            initiator_sign_public_key,
            initiator_crypt_public_key,
        );
        let pin_secret = Zeroizing::new(random_bytes(PIN_SECRET_SIZE));
        let pin = derive_pin(&pin_secret, &pin_context);
        let context = PakeContext::new(
            session_id_bytes,
            initiator_app_instance_id.to_owned(),
            self.app_info.app_instance_id.clone(),
            pin_context,
        )?;
        let pake_session = self
            .pake_provider
            .create_session(PakeRole::Acceptor, &pin, &context)?;
        let local_pake_share = pake_session.local_share().to_vec();
        let pin_expires_at =
            (self.now_epoch_millis)().saturating_add(self.timings.pin_lifetime_millis);
        let pin_expires_at_mono =
            (self.monotonic_clock)().saturating_add(self.timings.pin_lifetime_millis);
        let mut offer = PairingOfferV3 {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
            session_id: session_id_bytes.to_vec(),
            request_hash: intent_hash.to_vec(),
            token_generation,
            pin_expires_at,
            initiator_app_instance_id: initiator_app_instance_id.to_owned(),
            acceptor_app_instance_id: self.app_info.app_instance_id.clone(),
            acceptor_sign_public_key: own_sign_public_key,
            acceptor_crypt_public_key: own_crypt_public_key,
            acceptor_nonce: acceptor_nonce.to_vec(),
            acceptor_pake_share: local_pake_share.clone(),
            signature: Vec::new(),
            acceptor_tls_spki_sha256: include_acceptor_tls_spki
                .then(|| self.secure_store.tls_identity().spki_sha256().to_vec()),
        };
        offer.signature = sign_data(
            &key_pair.sign.secret,
            &encode_offer_signature_payload(&offer),
        );
        Ok(GenerationMaterial {
            pin,
            pake_session: Arc::new(pake_session),
            local_pake_share,
            offer_hash: offer_hash(&offer).to_vec(),
            offer,
            pin_expires_at,
            pin_expires_at_mono,
        })
    }

    /// Prepares the single generation for a QR-driven Pairing v3 session using the active slot's
    /// 128-bit `qr_secret` directly as the SPAKE2 password (no 6-digit PIN derivation).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_qr_generation(
        &self,
        session_id_bytes: &[u8],
        qr_secret: &Zeroizing<String>,
        initiator_app_instance_id: &str,
        initiator_sign_public_key: &[u8],
        initiator_crypt_public_key: &[u8],
        intent_hash: &[u8],
        acceptor_nonce: &[u8],
        include_acceptor_tls_spki: bool,
        proof_window_millis: i64,
    ) -> Result<GenerationMaterial, PakeError> {
        let key_pair = self.secure_store.secure_key_pair();
        let own_sign_public_key = key_pair.sign_public_key_bytes();
        let own_crypt_public_key = key_pair.crypt_public_key_bytes();
        let pin_context = encode_pin_context(
            session_id_bytes,
            1,
            &self.app_info.app_instance_id,
            initiator_app_instance_id,
            &own_sign_public_key,
            &own_crypt_public_key,
            initiator_sign_public_key,
            initiator_crypt_public_key,
        );
        let context = PakeContext::new(
            session_id_bytes,
            initiator_app_instance_id.to_owned(),
            self.app_info.app_instance_id.clone(),
            pin_context,
        )?;
        let pake_session =
            self.pake_provider
                .create_session(PakeRole::Acceptor, qr_secret, &context)?;
        let local_pake_share = pake_session.local_share().to_vec();
        let pin_expires_at = (self.now_epoch_millis)().saturating_add(proof_window_millis);
        let pin_expires_at_mono = (self.monotonic_clock)().saturating_add(proof_window_millis);
        let mut offer = PairingOfferV3 {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
            session_id: session_id_bytes.to_vec(),
            request_hash: intent_hash.to_vec(),
            token_generation: 1,
            pin_expires_at,
            initiator_app_instance_id: initiator_app_instance_id.to_owned(),
            acceptor_app_instance_id: self.app_info.app_instance_id.clone(),
            acceptor_sign_public_key: own_sign_public_key,
            acceptor_crypt_public_key: own_crypt_public_key,
            acceptor_nonce: acceptor_nonce.to_vec(),
            acceptor_pake_share: local_pake_share.clone(),
            signature: Vec::new(),
            acceptor_tls_spki_sha256: include_acceptor_tls_spki
                .then(|| self.secure_store.tls_identity().spki_sha256().to_vec()),
        };
        offer.signature = sign_data(
            &key_pair.sign.secret,
            &encode_offer_signature_payload(&offer),
        );
        Ok(GenerationMaterial {
            pin: qr_secret.clone(),
            pake_session: Arc::new(pake_session),
            local_pake_share,
            offer_hash: offer_hash(&offer).to_vec(),
            offer,
            pin_expires_at,
            pin_expires_at_mono,
        })
    }

    pub(super) fn runtime(&self, session_id: &str) -> Option<Arc<AcceptorRuntime>> {
        lock(&self.acceptor_runtimes).get(session_id).cloned()
    }

    pub(super) fn start_acceptor_runtime(
        self: &Arc<Self>,
        session_id: &str,
        offer: PairingOfferV3,
    ) {
        let runtime = Arc::new(AcceptorRuntime {
            current_offer: tokio::sync::Mutex::new(offer),
            rotation_nudge: Notify::new(),
            rotation_task: Mutex::default(),
        });
        lock(&self.acceptor_runtimes).insert(session_id.to_owned(), runtime.clone());
        let task = tokio::spawn(rotation_loop(Arc::downgrade(self), session_id.to_owned()));
        *lock(&runtime.rotation_task) = Some(task);
    }

    /// Registers an acceptor runtime for a QR-driven session so byte-identical `qr/intent`
    /// retries return the exact cached offer without spawning a manual PIN rotation task.
    pub(super) fn register_qr_acceptor_runtime(&self, session_id: &str, offer: PairingOfferV3) {
        let runtime = Arc::new(AcceptorRuntime {
            current_offer: tokio::sync::Mutex::new(offer),
            rotation_nudge: Notify::new(),
            rotation_task: Mutex::default(),
        });
        lock(&self.acceptor_runtimes).insert(session_id.to_owned(), runtime);
    }

    /// One rotation step. `None` ends the loop.
    async fn rotate_once(&self, session_id: &str) -> Option<RotationStep> {
        let session = self.session_store.get(session_id)?;
        let now_mono = (self.monotonic_clock)();
        let next_generation = match decide_rotation_step(
            session.state,
            session.token_generation,
            session.pin_expires_at_mono,
            session.generation_frozen_until_mono,
            now_mono,
        ) {
            RotationDecision::Stop => return None,
            RotationDecision::WaitMillis(wait_ms) => {
                let runtime = self.runtime(session_id)?;
                return Some(RotationStep::Wait(Duration::from_millis(wait_ms), runtime));
            }
            RotationDecision::Rotate { next_generation } => next_generation,
        };
        let runtime = self.runtime(session_id)?;
        let material = self
            .prepare_generation(
                &session.session_id_bytes,
                next_generation,
                &session.peer_app_instance_id,
                &session.peer_sign_public_key,
                &session.peer_crypt_public_key,
                session.intent_hash.as_deref()?,
                &session.local_nonce,
                session.peer_tls_spki_sha256.is_some(),
            )
            .ok()?;
        let (generation, offer) = material.into_new_generation();
        // Store rotation and offer replacement publish atomically with respect to retries.
        let mut current_offer = runtime.current_offer.lock().await;
        let rotate_result = self
            .session_store
            .rotate_generation(session_id, session.token_generation, generation)
            .await;
        if let PairingRotateResult::Rotated(ref rotated) = rotate_result {
            *current_offer = offer;
            tracing::info!(
                "pairing v3 generation rotated session={} generation={}",
                short_id(session_id),
                rotated.token_generation
            );
        }
        should_continue_rotation(&rotate_result).then_some(RotationStep::Again)
    }

    pub(super) fn ensure_maintenance(self: &Arc<Self>) {
        let mut task = lock(&self.maintenance_task);
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        *task = Some(tokio::spawn(maintenance_loop(Arc::downgrade(self))));
    }

    /// One maintenance pass. Returns false when the loop should stop.
    async fn maintain_once(&self) -> bool {
        for expired in self.session_store.expire_due_sessions().await {
            self.cleanup_runtime(&expired.session_id);
        }
        self.session_store.prune_terminal(TERMINAL_RETENTION_MILLIS);
        // Stop only under the lock, re-checking emptiness: a session created after an
        // unlocked check saw this task as running and did not start a new one.
        let mut task = lock(&self.maintenance_task);
        if self.session_store.is_empty() {
            *task = None;
            return false;
        }
        true
    }

    pub(super) fn cleanup_runtime(&self, session_id: &str) {
        let runtime = lock(&self.acceptor_runtimes).remove(session_id);
        if let Some(task) = runtime.and_then(|r| lock(&r.rotation_task).take()) {
            task.abort();
        }
        lock(&self.initiator_runtimes).remove(session_id);
    }
}

async fn rotation_loop(service: Weak<PairingProtocolV3Service>, session_id: String) {
    loop {
        let Some(strong) = service.upgrade() else {
            return;
        };
        let step = strong.rotate_once(&session_id).await;
        // Wait without keeping the service alive.
        drop(strong);
        match step {
            None => return,
            Some(RotationStep::Again) => {}
            Some(RotationStep::Wait(wait, runtime)) => {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = runtime.rotation_nudge.notified() => {}
                }
            }
        }
    }
}

enum RotationStep {
    /// Re-check at once.
    Again,
    /// Sleep until the PIN is due, or until a failed proof nudges the runtime.
    Wait(Duration, Arc<AcceptorRuntime>),
}

async fn maintenance_loop(service: Weak<PairingProtocolV3Service>) {
    loop {
        tokio::time::sleep(MAINTENANCE_INTERVAL).await;
        let Some(service) = service.upgrade() else {
            return;
        };
        if !service.maintain_once().await {
            return;
        }
    }
}
