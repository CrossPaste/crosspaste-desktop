use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crosspaste_core::dto::pairing_v3::{
    PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3, PairingProofResponseV3,
    PairingProofV3, PairingV3ErrorCode::*,
};
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::key_schedule::identity_signature_payload;
use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, PakeRole};
use crosspaste_crypto::signature::sign_data;

use super::*;
use crate::pairing::session::PairingSession;
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::test_support::{
    ACCEPTOR_ID, INITIATOR_ID, Options, PeerTransport, pair, service,
};

struct Harness {
    service: Arc<PairingProtocolV3Service>,
    secure_io: Arc<crosspaste_storage::secure::SqlSecureDao>,
}

fn harness(options: Options) -> Harness {
    let (service, secure_io, _) = service(ACCEPTOR_ID, options, Arc::new(PeerTransport::default()));
    Harness { service, secure_io }
}

fn initiator() -> (PairingV3InitiatorEngine, Arc<SecureKeyPair>) {
    let keys = Arc::new(SecureKeyPair::generate());
    let engine = PairingV3InitiatorEngine::new(
        INITIATOR_ID.into(),
        keys.clone(),
        Arc::new(Spake2PakeProvider::new()),
    );
    (engine, keys)
}

impl Harness {
    async fn intent(&self, intent: &PairingIntentV3) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        self.service
            .handle_intent(intent, INITIATOR_ID, Some("10.0.0.2"))
            .await
    }

    async fn proof(
        &self,
        proof: &PairingProofV3,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        self.service
            .handle_proof(proof, INITIATOR_ID, Some("10.0.0.2"))
            .await
    }

    async fn commit(
        &self,
        commit: &PairingCommitV3,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        self.service.handle_commit(commit, INITIATOR_ID).await
    }

    fn session(&self, offer: &PairingOfferV3) -> PairingSession {
        self.service
            .session_store()
            .get(&hex(&offer.session_id))
            .unwrap()
    }

    /// The PIN the acceptor displays for the offer's session.
    fn pin(&self, offer: &PairingOfferV3) -> String {
        self.session(offer).pin.unwrap().to_string()
    }

    /// An engine whose intent was answered with an accepted offer.
    async fn offered(&self) -> (PairingV3InitiatorEngine, Arc<SecureKeyPair>, PairingOfferV3) {
        let (mut engine, keys) = initiator();
        let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
        let offer = self.intent(&intent).await.unwrap();
        engine.accept_offer(offer.clone()).unwrap();
        (engine, keys, offer)
    }

    async fn wait_for(&self, offer: &PairingOfferV3, done: impl Fn(&PairingSession) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.session(offer)) {
            assert!(
                Instant::now() < deadline,
                "timed out: {:?}",
                self.session(offer)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn complete(
    h: &Harness,
    engine: &mut PairingV3InitiatorEngine,
    pin: &str,
) -> PairingCommitAckV3 {
    let proof = engine.build_proof(pin).unwrap();
    let response = h.proof(&proof).await.unwrap();
    assert!(engine.verify_proof_response(&response).unwrap());
    let ack = h.commit(&engine.build_commit().unwrap()).await.unwrap();
    assert!(engine.verify_commit_ack(&ack).unwrap());
    ack
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairs_with_the_initiator_engine_and_trusts_its_key() {
    let h = harness(Options::default());
    let (mut engine, keys, offer) = h.offered().await;
    assert_eq!(h.session(&offer).state, PinAvailable);

    let pin = h.pin(&offer);
    complete(&h, &mut engine, &pin).await;

    assert_eq!(h.session(&offer).state, Trusted);
    assert_eq!(
        h.secure_io.serialized_public_key(INITIATOR_ID).unwrap(),
        Some(keys.crypt_public_key_bytes())
    );
    assert_eq!(
        engine.acceptor_crypt_public_key().unwrap(),
        h.service
            .secure_store
            .secure_key_pair()
            .crypt_public_key_bytes()
    );
}

#[tokio::test]
async fn intent_refusals() {
    let h = harness(Options::default());
    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();

    assert_eq!(
        h.service.handle_intent(&intent, "someone-else", None).await,
        Err(PairingIdentityInvalid)
    );
    let mut tampered = intent.clone();
    tampered.initiator_display_name.push('!');
    assert_eq!(h.intent(&tampered).await, Err(PairingIdentityInvalid));
    let mut wrong_target = intent.clone();
    wrong_target.target_app_instance_id = "other".into();
    assert_eq!(h.intent(&wrong_target).await, Err(PairingIdentityInvalid));
    let mut suites = intent.clone();
    suites.supported_ciphersuites = vec!["OTHER".into()];
    assert_eq!(h.intent(&suites).await, Err(PairingCiphersuiteUnsupported));
    let mut version = intent.clone();
    version.protocol_version = 2;
    assert_eq!(h.intent(&version).await, Err(PairingVersionUnsupported));

    h.service.acceptance_window().close();
    assert_eq!(h.intent(&intent).await, Err(PairingDisabled));

    let disabled = harness(Options {
        v3_enabled: false,
        ..Options::default()
    });
    assert_eq!(
        disabled.intent(&intent).await,
        Err(PairingVersionUnsupported)
    );
}

#[tokio::test]
async fn intent_retry_returns_the_same_offer() {
    let h = harness(Options::default());
    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
    let first = h.intent(&intent).await.unwrap();
    let second = h.intent(&intent).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(h.service.session_store().active_sessions().len(), 1);
}

#[tokio::test]
async fn fresh_intent_from_the_same_peer_replaces_the_stale_session() {
    let h = harness(Options::default());
    let keys = Arc::new(SecureKeyPair::generate());
    let provider = Arc::new(Spake2PakeProvider::new());
    let mut first =
        PairingV3InitiatorEngine::new(INITIATOR_ID.into(), keys.clone(), provider.clone());
    let mut second = PairingV3InitiatorEngine::new(INITIATOR_ID.into(), keys, provider);
    let old = h
        .intent(&first.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    let new = h
        .intent(&second.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    assert_ne!(old.session_id, new.session_id);
    assert_eq!(h.session(&old).state, Cancelled);
    assert_eq!(h.session(&new).state, PinAvailable);
}

#[tokio::test]
async fn rate_limited_per_peer() {
    let h = harness(Options {
        max_attempts_per_key: 1,
        ..Options::default()
    });
    let (mut engine, _) = initiator();
    h.intent(&engine.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    let (mut other, _) = initiator();
    assert_eq!(
        h.intent(&other.create_intent(ACCEPTOR_ID, "Phone").unwrap())
            .await,
        Err(PairingRateLimited),
        "same app instance id and address"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_pin_rotates_the_generation_and_the_new_pin_pairs() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let pin = h.pin(&offer);
    let wrong = if pin == "000000" { "000001" } else { "000000" };

    let proof = engine.build_proof(wrong).unwrap();
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));

    // The failure nudges the rotation task: generation 2 appears without waiting for expiry.
    h.wait_for(&offer, |s| s.token_generation == 2 && s.pin.is_some())
        .await;
    let resent = engine.intent().unwrap().clone();
    let rotated = h.intent(&resent).await.unwrap();
    assert_eq!(rotated.session_id, offer.session_id);
    assert_eq!(rotated.token_generation, 2);
    engine.accept_offer(rotated.clone()).unwrap();
    complete(&h, &mut engine, &h.pin(&rotated)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_for_a_dead_generation_is_refused() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let wrong = if h.pin(&offer) == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert_eq!(
        h.proof(&engine.build_proof(wrong).unwrap()).await,
        Err(PairingProofInvalid)
    );
    // Generation 1 died with the failure: no second guess against it is evaluated.
    engine.accept_offer(offer.clone()).unwrap();
    let retry = engine.build_proof("111111").unwrap();
    assert_eq!(h.proof(&retry).await, Err(PairingPinExpired));
}

#[tokio::test]
async fn failure_budget_locks_the_window() {
    let h = harness(Options {
        max_proof_failures: 1,
        ..Options::default()
    });
    let (mut engine, _, offer) = h.offered().await;
    let wrong = if h.pin(&offer) == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert_eq!(
        h.proof(&engine.build_proof(wrong).unwrap()).await,
        Err(PairingProofInvalid)
    );
    assert!(h.service.acceptance_window().is_locked());

    let (mut next, _) = initiator();
    assert_eq!(
        h.intent(&next.create_intent(ACCEPTOR_ID, "Phone").unwrap())
            .await,
        Err(PairingDisabled)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byte_identical_commit_retry_gets_the_same_receipt() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let proof = engine.build_proof(&h.pin(&offer)).unwrap();
    let response = h.proof(&proof).await.unwrap();
    assert!(engine.verify_proof_response(&response).unwrap());
    let commit = engine.build_commit().unwrap();

    let first = h.commit(&commit).await.unwrap();
    let retry = h.commit(&commit).await.unwrap();
    assert_eq!(first, retry);
    assert_eq!(
        h.service.handle_commit(&commit, "someone-else").await,
        Err(PairingSessionNotFound)
    );
    let mut forged = commit.clone();
    forged.commit_mac[0] ^= 1;
    assert_eq!(h.commit(&forged).await, Err(PairingSessionConsumed));
    assert!(engine.verify_commit_ack(&retry).unwrap());
}

/// A proof built with the right PIN, then tampered: every security check must reject it
/// through the failure funnel (generation dies and rotates), like a wrong PIN.
async fn tampered_proof_is_rejected(tamper: impl FnOnce(&mut PairingProofV3)) {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let mut proof = engine.build_proof(&h.pin(&offer)).unwrap();
    tamper(&mut proof);
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));
    h.wait_for(&offer, |s| s.token_generation == 2 && s.pin.is_some())
        .await;
    assert_eq!(h.session(&offer).state, PinAvailable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_a_foreign_transcript_hash_is_rejected() {
    tampered_proof_is_rejected(|p| p.transcript_hash[0] ^= 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_a_tampered_key_confirmation_is_rejected() {
    tampered_proof_is_rejected(|p| p.initiator_key_confirmation[0] ^= 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_signed_by_a_foreign_identity_is_rejected() {
    tampered_proof_is_rejected(|p| {
        p.initiator_identity_signature = sign_data(
            &SecureKeyPair::generate().sign.secret,
            &identity_signature_payload(PakeRole::Initiator, &p.transcript_hash),
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_an_off_curve_share_is_rejected() {
    tampered_proof_is_rejected(|p| p.initiator_pake_share[1..].fill(0xFF)).await;
}

#[tokio::test]
async fn compressed_proof_share_is_rejected_at_the_wire_boundary() {
    let h = harness(Options {
        max_proof_failures: 1,
        ..Options::default()
    });
    let (mut engine, _, offer) = h.offered().await;
    let mut proof = engine.build_proof(&h.pin(&offer)).unwrap();
    proof.initiator_pake_share[0] = 0x02;
    proof.initiator_pake_share.truncate(33);
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));
    // Refused by shape before any budget is spent.
    let session = h.session(&offer);
    assert_eq!((session.state, session.token_generation), (PinAvailable, 1));
    assert!(!h.service.acceptance_window().is_locked());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commit_replay_after_the_session_is_pruned_resolves_from_the_receipt_cache() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let proof = engine.build_proof(&h.pin(&offer)).unwrap();
    assert!(
        engine
            .verify_proof_response(&h.proof(&proof).await.unwrap())
            .unwrap()
    );
    let commit = engine.build_commit().unwrap();
    let ack = h.commit(&commit).await.unwrap();
    assert!(h.service.dismiss_session(&hex(&offer.session_id)));
    assert!(
        h.service
            .session_store()
            .get(&hex(&offer.session_id))
            .is_none()
    );

    assert_eq!(h.commit(&commit).await, Ok(ack));
    assert_eq!(
        h.service.handle_commit(&commit, "someone-else").await,
        Err(PairingSessionNotFound)
    );
    let mut forged = commit.clone();
    forged.commit_mac[0] ^= 1;
    assert_eq!(h.commit(&forged).await, Err(PairingSessionConsumed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_service_stops_its_background_tasks() {
    let h = harness(Options::default());
    let (_, _, offer) = h.offered().await;
    let weak = Arc::downgrade(&h.service);
    let store = h.service.session_store().clone();
    drop(h);
    // Nothing but the caller kept the service alive: no task holds it while waiting.
    assert!(weak.upgrade().is_none());
    assert!(store.get(&hex(&offer.session_id)).is_some());
}

#[tokio::test]
async fn peer_cancel_and_local_reject() {
    let h = harness(Options::default());
    let (engine, _, offer) = h.offered().await;
    let cancel = engine.build_cancel().unwrap();
    // Another peer cannot cancel it.
    h.service
        .handle_cancel(&cancel, "someone-else")
        .await
        .unwrap();
    assert_eq!(h.session(&offer).state, PinAvailable);
    h.service
        .handle_cancel(&cancel, INITIATOR_ID)
        .await
        .unwrap();
    assert_eq!(h.session(&offer).state, Cancelled);

    let (_, _, offer) = h.offered().await;
    assert!(h.service.reject_session(&hex(&offer.session_id)).await);
    assert_eq!(h.session(&offer).state, Rejected);
    assert!(!h.service.reject_session(&hex(&offer.session_id)).await);
    assert!(h.service.dismiss_session(&hex(&offer.session_id)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_pin_rotates_and_expired_session_ends() {
    let h = harness(Options {
        timings: PairingV3Timings {
            pin_lifetime_millis: 100,
            generation_grace_millis: 50,
            session_ttl_millis: 600,
        },
        ..Options::default()
    });
    let (_, _, offer) = h.offered().await;
    h.wait_for(&offer, |s| s.token_generation >= 2).await;
    h.wait_for(&offer, |s| s.state == Expired).await;
    assert!(h.session(&offer).pin.is_none());
}

// Initiator role, against an acceptor service in the same process

fn paired() -> PairingV3PinResult {
    PairingV3PinResult::Paired {
        peer_app_instance_id: ACCEPTOR_ID.into(),
    }
}

#[tokio::test]
async fn initiator_pairs_and_both_sides_trust_the_other_key() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());

    assert_eq!(
        p.acceptor_io.serialized_public_key(INITIATOR_ID).unwrap(),
        Some(p.initiator_keys.crypt_public_key_bytes())
    );
    assert_eq!(
        p.initiator_io.serialized_public_key(ACCEPTOR_ID).unwrap(),
        Some(p.acceptor_keys.crypt_public_key_bytes())
    );
    let card = p.acceptor_card().unwrap();
    assert_eq!((card.state, card.pin), (Trusted, None));
    assert_eq!(p.initiator_state(&session_id), Trusted);
}

#[tokio::test]
async fn initiator_futures_are_send() {
    let p = pair(Options::default());
    let initiator = p.initiator.clone();
    let to = p.to.clone();
    let started = tokio::spawn(async move { initiator.start_pairing(ACCEPTOR_ID, "A", &to).await });
    let PairingV3StartResult::Started { session_id, .. } = started.await.unwrap() else {
        panic!("not started");
    };
    let (initiator, to, pin) = (p.initiator.clone(), p.to.clone(), p.displayed_pin());
    let result = tokio::spawn(async move { initiator.submit_pin(&session_id, &pin, &to).await });
    assert_eq!(result.await.unwrap(), paired());
}

#[tokio::test]
async fn wrong_pin_invalidates_the_generation_and_a_refresh_recovers() {
    let p = pair(Options::default());
    let (session_id, generation) = p.started().await;
    let pin = p.displayed_pin();
    let wrong = format!("{}{}", &pin[..5], (pin.as_bytes()[5] - b'0' + 1) % 10);

    assert_eq!(
        p.submit(&session_id, &wrong).await,
        PairingV3PinResult::Refused(PairingProofInvalid)
    );
    p.wait_for_acceptor(|card| {
        card.state == PinAvailable && card.token_generation > generation && card.pin.is_some()
    })
    .await;

    let refreshed = p.initiator.refresh_offer(&session_id, &p.to).await;
    let PairingV3RefreshResult::Refreshed {
        token_generation, ..
    } = refreshed
    else {
        panic!("not refreshed: {refreshed:?}");
    };
    assert!(token_generation > generation);
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
}

#[tokio::test]
async fn lost_proof_response_is_recovered_by_restarting_the_session() {
    let p = pair(Options::default());
    let (first, _) = p.started().await;
    let pin = p.displayed_pin();
    p.transport
        .drop_proof_response
        .store(true, Ordering::SeqCst);
    assert_eq!(
        p.submit(&first, &pin).await,
        PairingV3PinResult::NetworkError {
            failure: ClientApiError::UnknownError,
            commit_pending: false,
        }
    );
    p.transport
        .drop_proof_response
        .store(false, Ordering::SeqCst);
    // The acceptor verified the proof and left the PIN step behind.
    assert_eq!(p.acceptor_card().unwrap().state, PeerConfirmed);

    // Refreshing replays the same session, so no further proof can succeed on it.
    p.initiator.refresh_offer(&first, &p.to).await;
    assert!(matches!(
        p.submit(&first, &pin).await,
        PairingV3PinResult::Refused(_)
    ));

    assert!(p.initiator.cancel_session(&first, Some(&p.to)).await);
    let (second, _) = p.started().await;
    assert_ne!(first, second);
    assert_eq!(p.submit(&second, &p.displayed_pin()).await, paired());
    assert!(p.acceptor_io.exist_crypt_public_key(INITIATOR_ID).unwrap());
}

#[tokio::test]
async fn stale_generation_is_refused_and_a_refresh_adopts_the_current_one() {
    let p = pair(Options {
        timings: PairingV3Timings {
            pin_lifetime_millis: 300,
            generation_grace_millis: 200,
            ..PairingV3Timings::default()
        },
        ..Options::default()
    });
    let (session_id, generation) = p.started().await;
    let first_pin = p.displayed_pin();
    p.wait_for_acceptor(|card| card.token_generation > generation && card.pin.is_some())
        .await;

    assert_eq!(
        p.submit(&session_id, &first_pin).await,
        PairingV3PinResult::Refused(PairingPinExpired)
    );
    let refreshed = p.initiator.refresh_offer(&session_id, &p.to).await;
    assert!(
        matches!(refreshed, PairingV3RefreshResult::Refreshed { token_generation, .. } if token_generation > generation),
        "{refreshed:?}"
    );
}

#[tokio::test]
async fn cancel_propagates_to_the_acceptor() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    assert!(p.initiator.cancel_session(&session_id, Some(&p.to)).await);
    assert_eq!(p.initiator_state(&session_id), Cancelled);
    assert_eq!(p.acceptor_card().unwrap().state, Cancelled);
    assert!(!p.initiator.cancel_session(&session_id, Some(&p.to)).await);
}

#[tokio::test]
async fn interrupted_commit_is_finished_by_retry_commit() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    let pin = p.displayed_pin();
    p.transport.failing_commits.store(3, Ordering::SeqCst);

    assert_eq!(
        p.submit(&session_id, &pin).await,
        PairingV3PinResult::NetworkError {
            failure: ClientApiError::RequestTimeout,
            commit_pending: true,
        }
    );
    assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 3);
    assert_eq!(p.initiator_state(&session_id), Committing);

    assert_eq!(p.initiator.retry_commit(&session_id, &p.to).await, paired());
    assert_eq!(p.acceptor_card().unwrap().state, Trusted);
}

#[tokio::test]
async fn transient_commit_failure_is_retried_within_one_submit() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    p.transport.failing_commits.store(2, Ordering::SeqCst);
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
    assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn start_refusals() {
    let p = pair(Options::default());
    let refused = |code| PairingV3StartResult::Refused(code);
    assert_eq!(
        p.initiator.start_pairing(INITIATOR_ID, "Self", &p.to).await,
        refused(PairingIdentityInvalid)
    );
    assert_eq!(
        p.initiator.start_pairing("", "Nobody", &p.to).await,
        refused(PairingIdentityInvalid)
    );

    p.transport.unreachable.store(true, Ordering::SeqCst);
    assert_eq!(
        p.start().await,
        PairingV3StartResult::NetworkError(ClientApiError::ConnectionRefused)
    );
    p.transport.unreachable.store(false, Ordering::SeqCst);

    p.acceptor.acceptance_window().close();
    assert_eq!(p.start().await, refused(PairingDisabled));

    let (disabled, _, _) = service(
        INITIATOR_ID,
        Options {
            v3_enabled: false,
            ..Options::default()
        },
        p.transport.clone(),
    );
    assert_eq!(
        disabled.start_pairing(ACCEPTOR_ID, "A", &p.to).await,
        refused(PairingVersionUnsupported)
    );
    assert!(p.initiator.session_store().is_empty());
}

#[tokio::test]
async fn tampered_offers_are_refused() {
    type Tamper = fn(&mut PairingOfferV3);
    let cases: [(Tamper, PairingV3ErrorCode); 4] = [
        (|o| o.signature[10] ^= 1, PairingIdentityInvalid),
        (|o| o.request_hash[0] ^= 1, PairingTranscriptMismatch),
        (
            |o| o.acceptor_app_instance_id = "someone-else".into(),
            PairingTranscriptMismatch,
        ),
        (
            |o| o.selected_ciphersuite = "other-suite".into(),
            PairingCiphersuiteUnsupported,
        ),
    ];
    for (tamper, code) in cases {
        let p = pair(Options::default());
        *lock(&p.transport.tamper_offer) = Some(tamper);
        assert_eq!(p.start().await, PairingV3StartResult::Refused(code));
        assert!(p.initiator.session_store().is_empty());
    }
}

#[tokio::test]
async fn malformed_pin_is_refused_without_spending_the_generation() {
    let p = pair(Options::default());
    let (session_id, generation) = p.started().await;
    for pin in ["12345", "1234567", "12345a", "١٢٣٤٥٦"] {
        assert_eq!(
            p.submit(&session_id, pin).await,
            PairingV3PinResult::Refused(PairingProofInvalid)
        );
    }
    let card = p.acceptor_card().unwrap();
    assert_eq!(
        (card.state, card.token_generation),
        (PinAvailable, generation)
    );
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
}

#[tokio::test]
async fn forged_receipt_fails_the_session_without_trusting_the_peer() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    p.transport.tamper_ack.store(true, Ordering::SeqCst);
    assert_eq!(
        p.submit(&session_id, &p.displayed_pin()).await,
        PairingV3PinResult::Refused(PairingProofInvalid)
    );
    assert_eq!(p.initiator_state(&session_id), Failed);
    assert!(!p.initiator_io.exist_crypt_public_key(ACCEPTOR_ID).unwrap());
    assert_eq!(
        p.initiator.retry_commit(&session_id, &p.to).await,
        PairingV3PinResult::Refused(PairingInvalidState)
    );
}

#[tokio::test]
async fn refresh_after_the_acceptor_dropped_the_session_fails_it_locally() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    let acceptor_session = p.acceptor_card().unwrap().session_id;
    assert!(p.acceptor.reject_session(&acceptor_session).await);

    // The rejected intent is consumed: resending it is refused, and the local session ends.
    assert_eq!(
        p.initiator.refresh_offer(&session_id, &p.to).await,
        PairingV3RefreshResult::Refused(PairingSessionConsumed)
    );
    assert_eq!(p.initiator_state(&session_id), Failed);
    assert_eq!(
        p.initiator.refresh_offer(&session_id, &p.to).await,
        PairingV3RefreshResult::Refused(PairingSessionNotFound)
    );
}

#[tokio::test]
async fn wall_clock_rollback_does_not_stall_acceptor_pin_rotation() {
    use crate::pairing::acceptance_window::WindowOpenSource;
    use crate::pairing::monotonic_clock;
    use crate::pairing::test_clock::ManualClock;
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_storage::Database;
    use crosspaste_storage::secure::SqlSecureDao;

    let wall = ManualClock::default();
    wall.advance(1_700_000_000_000);
    let mono = monotonic_clock();

    let secure_io = Arc::new(SqlSecureDao::new(Arc::new(
        Database::open_in_memory().unwrap(),
    )));
    let key_pair = Arc::new(SecureKeyPair::generate());
    let window = Arc::new(
        PairingAcceptanceWindow::with_defaults(wall.clock()).with_monotonic_clock(mono.clone()),
    );
    window.open(WindowOpenSource::Local, 60_000);
    let service = Arc::new(
        PairingProtocolV3Service::new(
            AppInfo {
                app_instance_id: ACCEPTOR_ID.into(),
                app_version: "1.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "Acceptor".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            Arc::new(PeerTransport::default()),
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(mono.clone())),
            Arc::new(PairingRateLimiter::with_defaults(mono.clone())),
            Arc::new(SecureStore::new(key_pair, secure_io)),
            Arc::new(
                PairingSessionStore::with_defaults(wall.clock()).with_monotonic_clock(mono.clone()),
            ),
            window,
            Arc::new(|| true),
            PairingV3Timings {
                pin_lifetime_millis: 80,
                generation_grace_millis: 40,
                session_ttl_millis: 60_000,
            },
            wall.clock(),
        )
        .with_monotonic_clock(mono),
    );

    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
    let offer = service
        .handle_intent(&intent, INITIATOR_ID, Some("10.0.0.2"))
        .await
        .unwrap();
    let session_id = hex(&offer.session_id);

    // Roll the wall clock backward by 1 hour immediately after intent acceptance.
    wall.advance(-3_600_000);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let session = service.session_store().get(&session_id).unwrap();
        if session.token_generation >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "PIN rotation stalled after wall-clock rollback: gen={}",
            session.token_generation
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_grace_slot_completes_after_rotation_and_stays_hidden_from_pin_cards() {
    use crosspaste_core::net::qr_uri::{QR_URI_VERSION_V1, QrPairingUriV1};
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::pairing::key_fingerprint;
    use crosspaste_storage::Database;
    use crosspaste_storage::secure::SqlSecureDao;

    use crate::app_info_factory::create_app_info;
    use crate::endpoint_info_factory::EndpointInfoFactory;
    use crate::net::HostAndPort;
    use crate::net::network_interface::{
        DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
    };
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::pairing::acceptance_window::WindowOpenSource;
    use crate::pairing::qr_token_service::QrTokenService;
    use crate::pairing::test_support::service;

    let clock = crate::pairing::system_clock();
    let secure_io = Arc::new(SqlSecureDao::new(Arc::new(
        Database::open_in_memory().unwrap(),
    )));
    let acceptor_keys = Arc::new(SecureKeyPair::generate());
    let sign_fp = key_fingerprint::sha256(&acceptor_keys.sign_public_key_bytes());
    let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery: true,
            network_interfaces: Vec::new(),
        },
        Box::new(|| {
            vec![NetworkInterfaceInfo {
                name: "en0".into(),
                host_address: "192.168.1.42".into(),
                network_prefix_length: 24,
                is_likely_virtual: false,
                kind: Default::default(),
            }]
        }),
    ));
    let (_port_tx, port_rx) = tokio::sync::watch::channel(13129u16);
    let endpoint = EndpointInfoFactory::new(
        port_rx,
        Platform {
            name: Platform::MACOS.into(),
            arch: "aarch64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        },
    );
    let sync_info_factory = Arc::new(SyncInfoFactory::new(
        create_app_info(ACCEPTOR_ID.into()),
        endpoint,
    ));
    let qr_service = Arc::new(
        QrTokenService::with_lifetime(interfaces, sync_info_factory, 600, clock.clone())
            .with_grace_millis(500)
            .with_sign_key_fingerprint(sign_fp),
    );

    // Construct both peers before starting the short-lived rotation timer so setup time cannot
    // trigger an extra rotation before the grace-slot handshake runs.
    let window = Arc::new(PairingAcceptanceWindow::with_defaults(clock.clone()));
    window.open(WindowOpenSource::Local, 60_000);
    let acceptor = Arc::new(
        PairingProtocolV3Service::new(
            AppInfo {
                app_instance_id: ACCEPTOR_ID.into(),
                app_version: "3.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "Acceptor".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            Arc::new(PeerTransport::default()),
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::with_defaults(clock.clone())),
            Arc::new(SecureStore::new(acceptor_keys, secure_io.clone())),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            window,
            Arc::new(|| true),
            PairingV3Timings::default(),
            clock,
        )
        .with_qr_token_service(qr_service.clone()),
    );
    let transport = Arc::new(PeerTransport::default());
    let _ = transport.peer.set(acceptor.clone());
    let (initiator, initiator_io, _) = service(INITIATOR_ID, Options::default(), transport);

    qr_service.start(&tokio::runtime::Handle::current());
    let mut qr_rx = qr_service.subscribe();
    let first_slot = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(slot) = qr_service.current_qr_slot_for_test() {
                return slot;
            }
            qr_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    // Wait for one normal 600ms rotation so `first_slot` moves into the 500ms grace slot.
    let second_slot = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(slot) = qr_service.current_qr_slot_for_test()
                && slot.qr_token_id != first_slot.qr_token_id
            {
                return slot;
            }
            qr_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_ne!(first_slot.qr_token_id, second_slot.qr_token_id);
    assert!(
        qr_service
            .lookup_qr_secret(&first_slot.qr_token_id)
            .is_some()
    );

    let grace_uri = QrPairingUriV1 {
        version: QR_URI_VERSION_V1,
        app_instance_id: ACCEPTOR_ID.into(),
        port: 13129,
        hosts: vec!["192.168.1.42".into()],
        qr_token_id: first_slot.qr_token_id,
        qr_secret: (*first_slot.secret).clone(),
        sign_key_fingerprint: sign_fp,
        tls_spki_sha256: None,
        device_name: None,
        platform: None,
    };

    assert_eq!(
        initiator
            .pair_by_qr_uri(&grace_uri, &HostAndPort::new("10.0.0.1", 13129))
            .await,
        PairingV3PinResult::Paired {
            peer_app_instance_id: ACCEPTOR_ID.into(),
        }
    );
    assert!(
        secure_io
            .serialized_public_key(INITIATOR_ID)
            .unwrap()
            .is_some()
    );
    assert!(
        initiator_io
            .serialized_public_key(ACCEPTOR_ID)
            .unwrap()
            .is_some()
    );
    assert!(
        acceptor
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .is_empty()
    );

    qr_service.stop();
}

#[test]
fn resolve_initiator_display_name_prefers_device_name_and_falls_back_to_user_name() {
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("DESKTOP-ABC123"), "82634"),
        "DESKTOP-ABC123"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("  MacBook Pro  "), "geekcat"),
        "MacBook Pro"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(None, "alice"),
        "alice"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("   "), "alice"),
        "alice"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("Unknown"), "alice"),
        "alice"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("unknown"), "alice"),
        "alice"
    );
    assert_eq!(
        initiator::resolve_initiator_display_name(Some("Unknown"), "  "),
        "Unknown"
    );
    let long = "😀".repeat(MAX_DISPLAY_NAME_LENGTH);
    let truncated = initiator::resolve_initiator_display_name(Some(&long), "alice");
    assert_eq!(truncated.encode_utf16().count(), MAX_DISPLAY_NAME_LENGTH);
}

#[tokio::test]
async fn start_pairing_advertises_configured_local_display_name() {
    let clock = crate::pairing::system_clock();
    let acceptor_transport = Arc::new(PeerTransport::default());
    let (acceptor, _, _) = service(ACCEPTOR_ID, Options::default(), acceptor_transport);

    let initiator_transport = Arc::new(PeerTransport::default());
    let _ = initiator_transport.peer.set(acceptor.clone());
    let init_secure_io = Arc::new(crosspaste_storage::secure::SqlSecureDao::new(Arc::new(
        crosspaste_storage::Database::open_in_memory().expect("in-memory database"),
    )));
    let init_keys = Arc::new(SecureKeyPair::generate());
    let initiator = Arc::new(
        PairingProtocolV3Service::new(
            crosspaste_core::app_info::AppInfo {
                app_instance_id: INITIATOR_ID.into(),
                app_version: "1.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "82634".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            initiator_transport,
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::with_defaults(clock.clone())),
            Arc::new(SecureStore::new(init_keys, init_secure_io)),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            Arc::new(PairingAcceptanceWindow::with_defaults(clock.clone())),
            Arc::new(|| true),
            PairingV3Timings::default(),
            clock,
        )
        .with_local_display_name(Arc::new(|| "DESKTOP-OFFICE".into())),
    );

    let started = initiator
        .start_pairing(
            ACCEPTOR_ID,
            "Acceptor Mac",
            &crate::net::HostAndPort::new("10.0.0.1", 13129),
        )
        .await;
    let PairingV3StartResult::Started { session_id, .. } = started else {
        panic!("expected Started, got {started:?}");
    };
    let acceptor_session = acceptor.session_store().get(&session_id).expect("session");
    assert_eq!(acceptor_session.peer_display_name, "DESKTOP-OFFICE");
}

struct QrAcceptorFixture {
    acceptor: Arc<PairingProtocolV3Service>,
    qr_service: Arc<QrTokenService>,
    secure_io: Arc<crosspaste_storage::secure::SqlSecureDao>,
}

fn qr_acceptor_fixture(lifetime_millis: i64, grace_millis: i64) -> QrAcceptorFixture {
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::pairing::key_fingerprint;
    use crosspaste_storage::Database;
    use crosspaste_storage::secure::SqlSecureDao;

    use crate::app_info_factory::create_app_info;
    use crate::endpoint_info_factory::EndpointInfoFactory;
    use crate::net::network_interface::{
        DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
    };
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::pairing::acceptance_window::WindowOpenSource;
    use crate::pairing::qr_token_service::QrTokenService;

    let clock = crate::pairing::system_clock();
    let secure_io = Arc::new(SqlSecureDao::new(Arc::new(
        Database::open_in_memory().unwrap(),
    )));
    let acceptor_keys = Arc::new(SecureKeyPair::generate());
    let sign_fp = key_fingerprint::sha256(&acceptor_keys.sign_public_key_bytes());
    let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery: true,
            network_interfaces: Vec::new(),
        },
        Box::new(|| {
            vec![NetworkInterfaceInfo {
                name: "en0".into(),
                host_address: "192.168.1.42".into(),
                network_prefix_length: 24,
                is_likely_virtual: false,
                kind: Default::default(),
            }]
        }),
    ));
    let (_port_tx, port_rx) = tokio::sync::watch::channel(13129u16);
    let endpoint = EndpointInfoFactory::new(
        port_rx,
        Platform {
            name: Platform::MACOS.into(),
            arch: "aarch64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        },
    );
    let sync_info_factory = Arc::new(SyncInfoFactory::new(
        create_app_info(ACCEPTOR_ID.into()),
        endpoint,
    ));
    let qr_service = Arc::new(
        QrTokenService::with_lifetime(
            interfaces,
            sync_info_factory,
            lifetime_millis,
            clock.clone(),
        )
        .with_grace_millis(grace_millis)
        .with_sign_key_fingerprint(sign_fp),
    );
    let window = Arc::new(PairingAcceptanceWindow::with_defaults(clock.clone()));
    window.open(WindowOpenSource::Local, 60_000);
    let acceptor = Arc::new(
        PairingProtocolV3Service::new(
            AppInfo {
                app_instance_id: ACCEPTOR_ID.into(),
                app_version: "3.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "Acceptor".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            Arc::new(PeerTransport::default()),
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::with_defaults(clock.clone())),
            Arc::new(SecureStore::new(acceptor_keys, secure_io.clone())),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            window,
            Arc::new(|| true),
            PairingV3Timings::default(),
            clock,
        )
        .with_qr_token_service(qr_service.clone()),
    );
    QrAcceptorFixture {
        acceptor,
        qr_service,
        secure_io,
    }
}

async fn wait_for_next_qr_slot(
    qr_service: &QrTokenService,
    previous: Option<[u8; QR_TOKEN_ID_SIZE]>,
) -> crate::pairing::qr_token_service::ActiveQrSecret {
    let mut rx = qr_service.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(slot) = qr_service.current_qr_slot_for_test()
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

struct QrPeerHelper {
    id: String,
    keys: Arc<SecureKeyPair>,
    pake_provider: Arc<Spake2PakeProvider>,
}

impl QrPeerHelper {
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            keys: Arc::new(SecureKeyPair::generate()),
            pake_provider: Arc::new(Spake2PakeProvider::new()),
        }
    }

    fn signed_qr_intent(
        &self,
        qr_token_id: [u8; QR_TOKEN_ID_SIZE],
    ) -> crosspaste_core::dto::pairing_v3::PairingQrIntentV3 {
        use crosspaste_crypto::pairing::transcript_codec::encode_qr_intent_signature_payload;
        use crosspaste_crypto::pairing::{NONCE_SIZE, PROTOCOL_VERSION, REQUEST_ID_SIZE};
        use crosspaste_crypto::random_bytes;

        let mut intent = crosspaste_core::dto::pairing_v3::PairingQrIntentV3 {
            protocol_version: PROTOCOL_VERSION,
            request_id: random_bytes(REQUEST_ID_SIZE),
            initiator_app_instance_id: self.id.clone(),
            target_app_instance_id: ACCEPTOR_ID.into(),
            initiator_display_name: format!("Phone {}", self.id),
            initiator_sign_public_key: self.keys.sign_public_key_bytes(),
            initiator_crypt_public_key: self.keys.crypt_public_key_bytes(),
            initiator_nonce: random_bytes(NONCE_SIZE),
            supported_ciphersuites: vec![self.pake_provider.ciphersuite().to_owned()],
            qr_token_id: qr_token_id.to_vec(),
            signature: Vec::new(),
            initiator_tls_spki_sha256: None,
        };
        intent.signature = sign_data(
            &self.keys.sign.secret,
            &encode_qr_intent_signature_payload(&intent),
        );
        intent
    }

    fn build_proof_and_commit(
        &self,
        intent: &crosspaste_core::dto::pairing_v3::PairingQrIntentV3,
        offer: &PairingOfferV3,
        qr_secret: &str,
        qr_token_id: &[u8; QR_TOKEN_ID_SIZE],
    ) -> (PairingProofV3, PairingCommitV3) {
        use crosspaste_crypto::pairing::key_schedule::{
            commit_mac, derive_session_keys, initiator_confirmation,
        };
        use crosspaste_crypto::pairing::transcript_codec::{
            encode_pin_context, offer_hash, pairing_v3_qr_capability, qr_intent_hash,
            transcript_hash,
        };
        use crosspaste_crypto::pairing::{PROTOCOL_VERSION, PairingTranscript, PakeContext};

        let pin_context = encode_pin_context(
            &offer.session_id,
            offer.token_generation,
            ACCEPTOR_ID,
            &self.id,
            &offer.acceptor_sign_public_key,
            &offer.acceptor_crypt_public_key,
            &self.keys.sign_public_key_bytes(),
            &self.keys.crypt_public_key_bytes(),
        );
        let context = PakeContext::new(
            &offer.session_id,
            self.id.clone(),
            ACCEPTOR_ID.into(),
            pin_context,
        )
        .unwrap();
        let pake = self
            .pake_provider
            .create_session(PakeRole::Initiator, qr_secret, &context)
            .unwrap();
        let local_share = pake.local_share().to_vec();
        let shared_secret = pake
            .derive_shared_secret(&offer.acceptor_pake_share)
            .unwrap();
        let transcript = PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: offer.selected_ciphersuite.clone(),
            session_id: offer.session_id.clone(),
            token_generation: offer.token_generation,
            initiator_app_instance_id: self.id.clone(),
            acceptor_app_instance_id: ACCEPTOR_ID.into(),
            initiator_nonce: intent.initiator_nonce.clone(),
            acceptor_nonce: offer.acceptor_nonce.clone(),
            initiator_sign_public_key: self.keys.sign_public_key_bytes(),
            initiator_crypt_public_key: self.keys.crypt_public_key_bytes(),
            acceptor_sign_public_key: offer.acceptor_sign_public_key.clone(),
            acceptor_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
            initiator_pake_share: local_share.clone(),
            acceptor_pake_share: offer.acceptor_pake_share.clone(),
            intent_hash: qr_intent_hash(intent).to_vec(),
            offer_hash: offer_hash(offer).to_vec(),
            negotiated_capabilities: vec![pairing_v3_qr_capability(qr_token_id)],
        };
        let hash = transcript_hash(&transcript);
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        let proof = PairingProofV3 {
            session_id: offer.session_id.clone(),
            token_generation: offer.token_generation,
            initiator_pake_share: local_share,
            transcript_hash: hash.to_vec(),
            initiator_key_confirmation: initiator_confirmation(&keys, &hash).to_vec(),
            initiator_identity_signature: sign_data(
                &self.keys.sign.secret,
                &identity_signature_payload(PakeRole::Initiator, &hash),
            ),
        };
        let commit = PairingCommitV3 {
            session_id: offer.session_id.clone(),
            transcript_hash: hash.to_vec(),
            commit_mac: commit_mac(&keys, &hash).to_vec(),
        };
        (proof, commit)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_intent_toctou_rejects_stale_slot_after_consume_failures_and_stop_restart() {
    use crosspaste_crypto::pairing::key_fingerprint;
    use crosspaste_crypto::pairing::transcript_codec::qr_intent_hash;

    let f = qr_acceptor_fixture(30_000, 5_000);
    f.qr_service.start(&tokio::runtime::Handle::current());

    // 1. Pre-read slot invalidated by `consume_and_rotate` before insertion.
    let slot_consumed = wait_for_next_qr_slot(&f.qr_service, None).await;
    let peer1 = QrPeerHelper::new("toctou-peer-1");
    let intent1 = peer1.signed_qr_intent(slot_consumed.qr_token_id);
    f.qr_service.consume_and_rotate(&slot_consumed.qr_token_id);
    let err = f
        .acceptor
        .create_acceptor_qr_session(
            &intent1,
            &qr_intent_hash(&intent1),
            key_fingerprint::of(&intent1.initiator_sign_public_key),
            slot_consumed.clone(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, PairingPinExpired);
    assert!(f.acceptor.session_store().active_sessions().is_empty());
    assert!(lock(&f.acceptor.acceptor_runtimes).is_empty());

    // 2. Pre-read slot invalidated by 3 proof failures before insertion.
    let slot_failed = wait_for_next_qr_slot(&f.qr_service, Some(slot_consumed.qr_token_id)).await;
    let peer2 = QrPeerHelper::new("toctou-peer-2");
    let intent2 = peer2.signed_qr_intent(slot_failed.qr_token_id);
    assert!(
        !f.qr_service
            .record_qr_proof_failure(&slot_failed.qr_token_id)
    );
    assert!(
        !f.qr_service
            .record_qr_proof_failure(&slot_failed.qr_token_id)
    );
    assert!(
        f.qr_service
            .record_qr_proof_failure(&slot_failed.qr_token_id)
    );
    let err = f
        .acceptor
        .create_acceptor_qr_session(
            &intent2,
            &qr_intent_hash(&intent2),
            key_fingerprint::of(&intent2.initiator_sign_public_key),
            slot_failed.clone(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, PairingPinExpired);
    assert!(f.acceptor.session_store().active_sessions().is_empty());
    assert!(lock(&f.acceptor.acceptor_runtimes).is_empty());

    // 3. Pre-read slot invalidated by `stop()` before insertion.
    let slot_stopped = wait_for_next_qr_slot(&f.qr_service, Some(slot_failed.qr_token_id)).await;
    let peer3 = QrPeerHelper::new("toctou-peer-3");
    let intent3 = peer3.signed_qr_intent(slot_stopped.qr_token_id);
    f.qr_service.stop();
    let err = f
        .acceptor
        .create_acceptor_qr_session(
            &intent3,
            &qr_intent_hash(&intent3),
            key_fingerprint::of(&intent3.initiator_sign_public_key),
            slot_stopped.clone(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, PairingDisabled);
    assert!(f.acceptor.session_store().active_sessions().is_empty());
    assert!(lock(&f.acceptor.acceptor_runtimes).is_empty());

    // 4. Pre-read slot from previous generation invalidated after `stop()` + `start()`.
    f.qr_service.start(&tokio::runtime::Handle::current());
    let _fresh = wait_for_next_qr_slot(&f.qr_service, None).await;
    let peer4 = QrPeerHelper::new("toctou-peer-4");
    let intent4 = peer4.signed_qr_intent(slot_stopped.qr_token_id);
    let err = f
        .acceptor
        .create_acceptor_qr_session(
            &intent4,
            &qr_intent_hash(&intent4),
            key_fingerprint::of(&intent4.initiator_sign_public_key),
            slot_stopped,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, PairingPinExpired);
    assert!(f.acceptor.session_store().active_sessions().is_empty());
    assert!(lock(&f.acceptor.acceptor_runtimes).is_empty());

    f.qr_service.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_proof_and_commit_reject_revoked_slots_and_superseded_generations() {
    let f = qr_acceptor_fixture(30_000, 5_000);
    f.qr_service.start(&tokio::runtime::Handle::current());

    // --- Proof stage rejections without running async `cancel_*` first ---
    // 1. `consume_and_rotate` invalidates in-flight session at `handle_proof`.
    let slot = wait_for_next_qr_slot(&f.qr_service, None).await;
    let p1 = QrPeerHelper::new("proof-consume");
    let i1 = p1.signed_qr_intent(slot.qr_token_id);
    let o1 = f
        .acceptor
        .handle_qr_intent(&i1, &p1.id, Some("10.0.0.10"))
        .await
        .unwrap();
    let (proof1, _) = p1.build_proof_and_commit(&i1, &o1, &slot.secret, &slot.qr_token_id);
    f.qr_service.consume_and_rotate(&slot.qr_token_id);
    assert_eq!(
        f.acceptor
            .handle_proof(&proof1, &p1.id, Some("10.0.0.10"))
            .await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o1.session_id))
            .unwrap()
            .state,
        Cancelled
    );

    // 2. 3 proof failures invalidate another pre-opened session at `handle_proof`.
    let slot2 = wait_for_next_qr_slot(&f.qr_service, Some(slot.qr_token_id)).await;
    let p2 = QrPeerHelper::new("proof-3fail");
    let i2 = p2.signed_qr_intent(slot2.qr_token_id);
    let o2 = f
        .acceptor
        .handle_qr_intent(&i2, &p2.id, Some("10.0.0.11"))
        .await
        .unwrap();
    let (proof2, _) = p2.build_proof_and_commit(&i2, &o2, &slot2.secret, &slot2.qr_token_id);
    assert!(!f.qr_service.record_qr_proof_failure(&slot2.qr_token_id));
    assert!(!f.qr_service.record_qr_proof_failure(&slot2.qr_token_id));
    assert!(f.qr_service.record_qr_proof_failure(&slot2.qr_token_id));
    assert_eq!(
        f.acceptor
            .handle_proof(&proof2, &p2.id, Some("10.0.0.11"))
            .await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o2.session_id))
            .unwrap()
            .state,
        Cancelled
    );

    // 3. `stop()` + `start()` (generation bump) invalidates pre-opened session at `handle_proof`.
    let slot3 = wait_for_next_qr_slot(&f.qr_service, Some(slot2.qr_token_id)).await;
    let p3 = QrPeerHelper::new("proof-restart");
    let i3 = p3.signed_qr_intent(slot3.qr_token_id);
    let o3 = f
        .acceptor
        .handle_qr_intent(&i3, &p3.id, Some("10.0.0.12"))
        .await
        .unwrap();
    let (proof3, _) = p3.build_proof_and_commit(&i3, &o3, &slot3.secret, &slot3.qr_token_id);
    f.qr_service.stop();
    f.qr_service.start(&tokio::runtime::Handle::current());
    let _ = wait_for_next_qr_slot(&f.qr_service, None).await;
    assert_eq!(
        f.acceptor
            .handle_proof(&proof3, &p3.id, Some("10.0.0.12"))
            .await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o3.session_id))
            .unwrap()
            .state,
        Cancelled
    );

    // --- Commit stage (`PeerConfirmed -> Committing`) rejections without `cancel_*` ---
    // 4. `stop()` right before `handle_commit` rejects with `PairingDisabled`.
    let slot4 = wait_for_next_qr_slot(&f.qr_service, None).await;
    let p4 = QrPeerHelper::new("commit-stop");
    let i4 = p4.signed_qr_intent(slot4.qr_token_id);
    let o4 = f
        .acceptor
        .handle_qr_intent(&i4, &p4.id, Some("10.0.0.13"))
        .await
        .unwrap();
    let (proof4, commit4) = p4.build_proof_and_commit(&i4, &o4, &slot4.secret, &slot4.qr_token_id);
    f.acceptor
        .handle_proof(&proof4, &p4.id, Some("10.0.0.13"))
        .await
        .unwrap();
    f.qr_service.stop();
    assert_eq!(
        f.acceptor.handle_commit(&commit4, &p4.id).await,
        Err(PairingDisabled)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o4.session_id))
            .unwrap()
            .state,
        Cancelled
    );
    assert!(f.secure_io.serialized_public_key(&p4.id).unwrap().is_none());

    // 5. `stop()` + `start()` right before `handle_commit` rejects with `PairingPinExpired`.
    f.qr_service.start(&tokio::runtime::Handle::current());
    let slot5 = wait_for_next_qr_slot(&f.qr_service, None).await;
    let p5 = QrPeerHelper::new("commit-restart");
    let i5 = p5.signed_qr_intent(slot5.qr_token_id);
    let o5 = f
        .acceptor
        .handle_qr_intent(&i5, &p5.id, Some("10.0.0.14"))
        .await
        .unwrap();
    let (proof5, commit5) = p5.build_proof_and_commit(&i5, &o5, &slot5.secret, &slot5.qr_token_id);
    f.acceptor
        .handle_proof(&proof5, &p5.id, Some("10.0.0.14"))
        .await
        .unwrap();
    f.qr_service.stop();
    f.qr_service.start(&tokio::runtime::Handle::current());
    let _ = wait_for_next_qr_slot(&f.qr_service, None).await;
    assert_eq!(
        f.acceptor.handle_commit(&commit5, &p5.id).await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o5.session_id))
            .unwrap()
            .state,
        Cancelled
    );
    assert!(f.secure_io.serialized_public_key(&p5.id).unwrap().is_none());

    // 6. `consume_and_rotate` right before `handle_commit` rejects with `PairingPinExpired`.
    let slot6 = wait_for_next_qr_slot(&f.qr_service, None).await;
    let p6 = QrPeerHelper::new("commit-consumed");
    let i6 = p6.signed_qr_intent(slot6.qr_token_id);
    let o6 = f
        .acceptor
        .handle_qr_intent(&i6, &p6.id, Some("10.0.0.15"))
        .await
        .unwrap();
    let (proof6, commit6) = p6.build_proof_and_commit(&i6, &o6, &slot6.secret, &slot6.qr_token_id);
    f.acceptor
        .handle_proof(&proof6, &p6.id, Some("10.0.0.15"))
        .await
        .unwrap();
    f.qr_service.consume_and_rotate(&slot6.qr_token_id);
    assert_eq!(
        f.acceptor.handle_commit(&commit6, &p6.id).await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o6.session_id))
            .unwrap()
            .state,
        Cancelled
    );
    assert!(f.secure_io.serialized_public_key(&p6.id).unwrap().is_none());

    // 7. 3 proof failures right before `handle_commit` rejects with `PairingPinExpired`.
    let slot7 = wait_for_next_qr_slot(&f.qr_service, Some(slot6.qr_token_id)).await;
    let p7 = QrPeerHelper::new("commit-3fail");
    let i7 = p7.signed_qr_intent(slot7.qr_token_id);
    let o7 = f
        .acceptor
        .handle_qr_intent(&i7, &p7.id, Some("10.0.0.16"))
        .await
        .unwrap();
    let (proof7, commit7) = p7.build_proof_and_commit(&i7, &o7, &slot7.secret, &slot7.qr_token_id);
    f.acceptor
        .handle_proof(&proof7, &p7.id, Some("10.0.0.16"))
        .await
        .unwrap();
    assert!(!f.qr_service.record_qr_proof_failure(&slot7.qr_token_id));
    assert!(!f.qr_service.record_qr_proof_failure(&slot7.qr_token_id));
    assert!(f.qr_service.record_qr_proof_failure(&slot7.qr_token_id));
    assert_eq!(
        f.acceptor.handle_commit(&commit7, &p7.id).await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o7.session_id))
            .unwrap()
            .state,
        Cancelled
    );
    assert!(f.secure_io.serialized_public_key(&p7.id).unwrap().is_none());

    f.qr_service.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_concurrent_commits_allow_single_winner_and_idempotent_committing_retry_survives_stop() {
    let f = qr_acceptor_fixture(30_000, 5_000);
    f.qr_service.start(&tokio::runtime::Handle::current());

    // 1. Two distinct `PeerConfirmed` sessions on the same `qid` overlap at `handle_commit`:
    // pause Peer A right after `begin_commit_if` (in `Committing`, before persistence or
    // `cancel_qr_sessions_for_token` runs) and prove Peer B is atomically rejected by
    // `try_claim_qr_commit` before Peer A finishes persisting.
    let slot = wait_for_next_qr_slot(&f.qr_service, None).await;
    let peer_a = QrPeerHelper::new("race-peer-a");
    let peer_b = QrPeerHelper::new("race-peer-b");
    let intent_a = peer_a.signed_qr_intent(slot.qr_token_id);
    let intent_b = peer_b.signed_qr_intent(slot.qr_token_id);
    let offer_a = f
        .acceptor
        .handle_qr_intent(&intent_a, &peer_a.id, Some("10.0.0.21"))
        .await
        .unwrap();
    let offer_b = f
        .acceptor
        .handle_qr_intent(&intent_b, &peer_b.id, Some("10.0.0.22"))
        .await
        .unwrap();
    let (proof_a, commit_a) =
        peer_a.build_proof_and_commit(&intent_a, &offer_a, &slot.secret, &slot.qr_token_id);
    let (proof_b, commit_b) =
        peer_b.build_proof_and_commit(&intent_b, &offer_b, &slot.secret, &slot.qr_token_id);
    f.acceptor
        .handle_proof(&proof_a, &peer_a.id, Some("10.0.0.21"))
        .await
        .unwrap();
    f.acceptor
        .handle_proof(&proof_b, &peer_b.id, Some("10.0.0.22"))
        .await
        .unwrap();

    let sid_a = hex(&offer_a.session_id);
    let sid_b = hex(&offer_b.session_id);
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *lock(&f.acceptor.after_begin_commit_pause) = Some(TestCommitPause {
        session_id: sid_a.clone(),
        entered: entered.clone(),
        release: release.clone(),
    });

    let acceptor_a = f.acceptor.clone();
    let peer_a_id = peer_a.id.clone();
    let task_a = tokio::spawn(async move { acceptor_a.handle_commit(&commit_a, &peer_a_id).await });
    entered.notified().await;

    // Peer A is paused in `Committing` (not persisted yet, and `cancel_qr_sessions_for_token`
    // has NOT run yet so Peer B is still `PeerConfirmed`).
    assert_eq!(
        f.acceptor.session_store().get(&sid_a).unwrap().state,
        Committing
    );
    assert_eq!(
        f.acceptor.session_store().get(&sid_b).unwrap().state,
        PeerConfirmed
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer_a.id)
            .unwrap()
            .is_none()
    );

    // Peer B attempts to commit while Peer A is still in `Committing`: atomic commit claim MUST
    // reject Peer B immediately without persisting its key.
    assert_eq!(
        f.acceptor.handle_commit(&commit_b, &peer_b.id).await,
        Err(PairingPinExpired)
    );
    assert_eq!(
        f.acceptor.session_store().get(&sid_b).unwrap().state,
        Cancelled
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer_b.id)
            .unwrap()
            .is_none()
    );

    // Release Peer A and verify it completes persistence cleanly.
    release.notify_one();
    task_a
        .await
        .unwrap()
        .expect("Peer A claimed commit ownership and must succeed");
    assert_eq!(
        f.acceptor.session_store().get(&sid_a).unwrap().state,
        Trusted
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer_a.id)
            .unwrap()
            .is_some()
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer_b.id)
            .unwrap()
            .is_none()
    );

    // 2. A session that already entered `Committing` (or `Trusted`) still allows idempotent
    // `handle_commit` retries even after `qr_service.stop()`.
    let slot2 = wait_for_next_qr_slot(&f.qr_service, Some(slot.qr_token_id)).await;
    let peer_c = QrPeerHelper::new("committing-retry-peer");
    let intent_c = peer_c.signed_qr_intent(slot2.qr_token_id);
    let offer_c = f
        .acceptor
        .handle_qr_intent(&intent_c, &peer_c.id, Some("10.0.0.23"))
        .await
        .unwrap();
    let (proof_c, commit_c) =
        peer_c.build_proof_and_commit(&intent_c, &offer_c, &slot2.secret, &slot2.qr_token_id);
    f.acceptor
        .handle_proof(&proof_c, &peer_c.id, Some("10.0.0.23"))
        .await
        .unwrap();
    let sid_c = hex(&offer_c.session_id);
    assert!(matches!(
        f.acceptor.session_store().begin_commit(&sid_c).await,
        crate::pairing::session_store::PairingSessionTransitionResult::Success(_)
    ));

    // Close the QR page while the session is already `Committing`.
    f.qr_service.stop();
    let ack = f
        .acceptor
        .handle_commit(&commit_c, &peer_c.id)
        .await
        .expect("already-Committing session must complete even after QR stop");
    assert_eq!(
        f.acceptor.session_store().get(&sid_c).unwrap().state,
        Trusted
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer_c.id)
            .unwrap()
            .is_some()
    );
    // Idempotent retry in `Trusted` state after `stop()` must also return the exact same receipt.
    assert_eq!(
        f.acceptor.handle_commit(&commit_c, &peer_c.id).await,
        Ok(ack)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_session_opened_before_grace_expiry_still_completes_proof_and_commit() {
    let f = qr_acceptor_fixture(200, 40);
    f.qr_service.start(&tokio::runtime::Handle::current());

    let slot = wait_for_next_qr_slot(&f.qr_service, None).await;
    let peer = QrPeerHelper::new("grace-boundary-peer");
    let intent = peer.signed_qr_intent(slot.qr_token_id);
    let offer = f
        .acceptor
        .handle_qr_intent(&intent, &peer.id, Some("10.0.0.30"))
        .await
        .unwrap();
    let (proof, commit) =
        peer.build_proof_and_commit(&intent, &offer, &slot.secret, &slot.qr_token_id);

    // Wait for natural rotation + natural 40ms grace expiry (no explicit revocation).
    let _rotated = wait_for_next_qr_slot(&f.qr_service, Some(slot.qr_token_id)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if f.qr_service.lookup_qr_secret(&slot.qr_token_id).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("slot naturally expired past grace");

    f.acceptor
        .handle_proof(&proof, &peer.id, Some("10.0.0.30"))
        .await
        .expect("natural grace expiry must not break proof for already-opened session");
    f.acceptor
        .handle_commit(&commit, &peer.id)
        .await
        .expect("natural grace expiry must not break commit for already-opened session");
    assert!(
        f.secure_io
            .serialized_public_key(&peer.id)
            .unwrap()
            .is_some()
    );
    f.qr_service.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_peer_already_active_replacement_never_cancels_committing_session() {
    let f = qr_acceptor_fixture(200, 5_000);
    f.qr_service.start(&tokio::runtime::Handle::current());

    let slot1 = wait_for_next_qr_slot(&f.qr_service, None).await;
    let peer = QrPeerHelper::new("same-peer-committing");
    let intent1 = peer.signed_qr_intent(slot1.qr_token_id);
    let offer1 = f
        .acceptor
        .handle_qr_intent(&intent1, &peer.id, Some("10.0.0.31"))
        .await
        .unwrap();
    let (proof1, commit1) =
        peer.build_proof_and_commit(&intent1, &offer1, &slot1.secret, &slot1.qr_token_id);
    f.acceptor
        .handle_proof(&proof1, &peer.id, Some("10.0.0.31"))
        .await
        .unwrap();

    // Wait for a normal rotation so a fresh valid `slot2` is active while `session1` prepares to
    // commit on `slot1`.
    let slot2 = wait_for_next_qr_slot(&f.qr_service, Some(slot1.qr_token_id)).await;
    let sid1 = hex(&offer1.session_id);
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *lock(&f.acceptor.after_begin_commit_pause) = Some(TestCommitPause {
        session_id: sid1.clone(),
        entered: entered.clone(),
        release: release.clone(),
    });

    let acceptor_commit = f.acceptor.clone();
    let peer_id = peer.id.clone();
    let commit_task =
        tokio::spawn(async move { acceptor_commit.handle_commit(&commit1, &peer_id).await });
    entered.notified().await;
    assert_eq!(
        f.acceptor.session_store().get(&sid1).unwrap().state,
        Committing
    );

    // A fresh `qr/intent` from the SAME peer on valid `slot2` hits `PeerAlreadyActive(session1)`:
    // it MUST NOT cancel `session1` while `session1` is `Committing`.
    let intent2 = peer.signed_qr_intent(slot2.qr_token_id);
    assert_eq!(
        f.acceptor
            .handle_qr_intent(&intent2, &peer.id, Some("10.0.0.31"))
            .await,
        Err(PairingInvalidState)
    );
    assert_eq!(
        f.acceptor.session_store().get(&sid1).unwrap().state,
        Committing
    );

    release.notify_one();
    commit_task
        .await
        .unwrap()
        .expect("Committing session must finish undisturbed");
    assert_eq!(
        f.acceptor.session_store().get(&sid1).unwrap().state,
        Trusted
    );
    assert!(
        f.secure_io
            .serialized_public_key(&peer.id)
            .unwrap()
            .is_some()
    );
    f.qr_service.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qr_third_proof_failure_after_grace_slot_expiry_still_revokes_slot_and_cancels_peers() {
    let f = qr_acceptor_fixture(500, 80);
    f.qr_service.start(&tokio::runtime::Handle::current());

    let slot1 = wait_for_next_qr_slot(&f.qr_service, None).await;
    let wrong_secret = crosspaste_core::net::qr_uri::encode_qr_secret(&[0xEE; 16]);

    // Open 4 sessions against `slot1` while it is active.
    let p1 = QrPeerHelper::new("grace-fail-1");
    let p2 = QrPeerHelper::new("grace-fail-2");
    let p3 = QrPeerHelper::new("grace-fail-3");
    let p4 = QrPeerHelper::new("grace-fail-4");
    let i1 = p1.signed_qr_intent(slot1.qr_token_id);
    let i2 = p2.signed_qr_intent(slot1.qr_token_id);
    let i3 = p3.signed_qr_intent(slot1.qr_token_id);
    let i4 = p4.signed_qr_intent(slot1.qr_token_id);
    let o1 = f
        .acceptor
        .handle_qr_intent(&i1, &p1.id, Some("10.0.0.41"))
        .await
        .unwrap();
    let o2 = f
        .acceptor
        .handle_qr_intent(&i2, &p2.id, Some("10.0.0.42"))
        .await
        .unwrap();
    let o3 = f
        .acceptor
        .handle_qr_intent(&i3, &p3.id, Some("10.0.0.43"))
        .await
        .unwrap();
    let o4 = f
        .acceptor
        .handle_qr_intent(&i4, &p4.id, Some("10.0.0.44"))
        .await
        .unwrap();

    // First 2 wrong-secret proofs fail before `slot1`'s grace window expires.
    let (bad_p1, _) = p1.build_proof_and_commit(&i1, &o1, &wrong_secret, &slot1.qr_token_id);
    let (bad_p2, _) = p2.build_proof_and_commit(&i2, &o2, &wrong_secret, &slot1.qr_token_id);
    assert_eq!(
        f.acceptor
            .handle_proof(&bad_p1, &p1.id, Some("10.0.0.41"))
            .await,
        Err(PairingProofInvalid)
    );
    assert_eq!(
        f.acceptor
            .handle_proof(&bad_p2, &p2.id, Some("10.0.0.42"))
            .await,
        Err(PairingProofInvalid)
    );

    // Wait for natural rotation + grace expiry so `grace_slot` is cleared by `lookup_qr_secret`.
    let _rotated = wait_for_next_qr_slot(&f.qr_service, Some(slot1.qr_token_id)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if f.qr_service.lookup_qr_secret(&slot1.qr_token_id).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("slot1 expired past grace");
    let newer_slot = wait_for_next_qr_slot(&f.qr_service, Some(slot1.qr_token_id)).await;
    assert_ne!(newer_slot.qr_token_id, slot1.qr_token_id);
    assert!(
        f.qr_service
            .is_qr_session_permitted(&slot1.qr_token_id, slot1.generation)
    );

    // 3rd wrong-secret proof arrives after `grace_slot` was cleared: must still trigger slot
    // revocation and cancel the remaining pre-opened session (`p4`).
    let (bad_p3, _) = p3.build_proof_and_commit(&i3, &o3, &wrong_secret, &slot1.qr_token_id);
    assert_eq!(
        f.acceptor
            .handle_proof(&bad_p3, &p3.id, Some("10.0.0.43"))
            .await,
        Err(PairingProofInvalid)
    );
    assert!(
        !f.qr_service
            .is_qr_session_permitted(&slot1.qr_token_id, slot1.generation)
    );
    assert_eq!(
        f.acceptor
            .session_store()
            .get(&hex(&o4.session_id))
            .unwrap()
            .state,
        Cancelled
    );
    let (good_p4, _) = p4.build_proof_and_commit(&i4, &o4, &slot1.secret, &slot1.qr_token_id);
    assert_eq!(
        f.acceptor
            .handle_proof(&good_p4, &p4.id, Some("10.0.0.44"))
            .await,
        Err(PairingCancelled)
    );
    // Newer active slot remains intact.
    assert!(
        f.qr_service
            .is_qr_session_permitted(&newer_slot.qr_token_id, newer_slot.generation)
    );
    f.qr_service.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_acceptor_commit_during_key_persistence_still_records_receipt_and_trusts_session()
 {
    let clock = crate::pairing::system_clock();
    let database = Arc::new(crosspaste_storage::Database::open_in_memory().unwrap());
    let secure_io = Arc::new(crosspaste_storage::secure::SqlSecureDao::new(
        database.clone(),
    ));
    let key_pair = Arc::new(SecureKeyPair::generate());
    let window = Arc::new(PairingAcceptanceWindow::new(5, clock.clone()));
    window.open(
        crate::pairing::acceptance_window::WindowOpenSource::Local,
        60_000,
    );
    let service = Arc::new(PairingProtocolV3Service::new(
        AppInfo {
            app_instance_id: ACCEPTOR_ID.into(),
            app_version: "1.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "acceptor user".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        Arc::new(PeerTransport::default()),
        Arc::new(Spake2PakeProvider::new()),
        Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
        Arc::new(PairingRateLimiter::new(5, 60_000, 60_000, clock.clone())),
        Arc::new(SecureStore::new(key_pair, secure_io.clone())),
        Arc::new(PairingSessionStore::with_defaults(clock.clone())),
        window,
        Arc::new(|| true),
        PairingV3Timings::default(),
        clock,
    ));

    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
    let offer = service
        .handle_intent(&intent, INITIATOR_ID, Some("10.0.0.2"))
        .await
        .unwrap();
    engine.accept_offer(offer.clone()).unwrap();
    let session_id = hex(&offer.session_id);
    let pin = service
        .session_store()
        .get(&session_id)
        .unwrap()
        .pin
        .unwrap()
        .to_string();
    let proof = engine.build_proof(&pin).unwrap();
    let proof_resp = service
        .handle_proof(&proof, INITIATOR_ID, Some("10.0.0.2"))
        .await
        .unwrap();
    assert!(engine.verify_proof_response(&proof_resp).unwrap());
    let commit = engine.build_commit().unwrap();

    // Hold SQLite's single write lock so `spawn_blocking` pauses inside key persistence.
    let writer_guard = database.write_connection();
    let service_for_req = service.clone();
    let commit_for_req = commit.clone();
    let req_handle = tokio::spawn(async move {
        service_for_req
            .handle_commit(&commit_for_req, INITIATOR_ID)
            .await
    });

    // Wait until the acceptor has transitioned to `Committing` and entered `complete_trust`.
    let enter_deadline = Instant::now() + Duration::from_secs(5);
    while service.session_store().get(&session_id).unwrap().state != Committing {
        assert!(Instant::now() < enter_deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Simulate the HTTP caller disconnecting while SQLite write is in flight.
    req_handle.abort();
    let _ = req_handle.await;

    // Release the SQLite writer so the detached commit task finishes persisting the key,
    // recording the receipt, and transitioning the session to `Trusted`.
    drop(writer_guard);

    let done_deadline = Instant::now() + Duration::from_secs(5);
    while service.session_store().get(&session_id).unwrap().state != Trusted {
        assert!(
            Instant::now() < done_deadline,
            "detached commit task must finish transitioning session to Trusted (state={:?})",
            service.session_store().get(&session_id).unwrap().state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        secure_io.exist_crypt_public_key(INITIATOR_ID).unwrap(),
        "peer crypt public key must be persisted"
    );

    // Byte-identical retry from the initiator must succeed with the recorded canonical ack.
    let replayed_ack = service
        .handle_commit(&commit, INITIATOR_ID)
        .await
        .expect("retry after disconnect must replay recorded ack");
    assert!(
        engine.verify_commit_ack(&replayed_ack).unwrap(),
        "replayed ack must verify against initiator session"
    );
}
