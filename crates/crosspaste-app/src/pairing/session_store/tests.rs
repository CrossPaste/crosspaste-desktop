use std::sync::Weak;
use std::sync::atomic::{AtomicUsize, Ordering};

use crosspaste_crypto::pairing::PairingSessionKeys;
use crosspaste_crypto::pairing::key_schedule::derive_session_keys;
use crosspaste_crypto::pairing::{
    CIPHERSUITE_SPAKE2_P256, NONCE_SIZE, PakeContext, Spake2PakeProvider,
};

use super::*;
use crate::pairing::DEFAULT_GENERATION_GRACE_MILLIS;
use crate::pairing::session_state::PairingSessionState::*;
use crate::pairing::test_clock::ManualClock;

const START: i64 = 1_000_000;

struct Fixture {
    clock: ManualClock,
    store: PairingSessionStore,
}

impl Fixture {
    fn new() -> Self {
        Self::with(
            DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
            DEFAULT_MAX_INTENT_TOMBSTONES,
            DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
        )
    }

    fn with(max_active: usize, max_tombstones: usize, tombstone_ttl: i64) -> Self {
        let clock = ManualClock::default();
        clock.advance(START);
        let store =
            PairingSessionStore::new(max_active, max_tombstones, tombstone_ttl, clock.clock());
        Self { clock, store }
    }

    fn now(&self) -> i64 {
        (self.clock.clock())()
    }

    /// A PIN-available acceptor session `id` from peer `fp-<id>`.
    fn session(&self, id: &str) -> PairingSession {
        let fingerprint = format!("fp-{id}");
        let request_id = format!("req-{id}");
        let mut intent_hash = request_id.as_bytes().to_vec();
        intent_hash.resize(32, 0);
        PairingSession {
            session_id: id.into(),
            session_id_bytes: id.as_bytes().to_vec(),
            role: PakeRole::Acceptor,
            mode: crate::pairing::session::PairingMode::ManualPin,
            qr_token_id: None,
            qr_generation: None,
            request_id,
            peer_app_instance_id: format!("app-{fingerprint}"),
            peer_display_name: format!("Device {id}"),
            peer_sign_public_key: vec![1; 8],
            peer_crypt_public_key: vec![2; 8],
            peer_key_fingerprint: fingerprint,
            local_nonce: vec![0; NONCE_SIZE],
            peer_nonce: vec![0; NONCE_SIZE],
            selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
            negotiated_capabilities: vec![],
            peer_tls_spki_sha256: None,
            intent_hash: Some(intent_hash),
            offer_hash: Some(vec![3; 32]),
            local_pake_share: Some(vec![4; 8]),
            peer_pake_share: None,
            token_generation: 1,
            pin: Some(Zeroizing::new("123456".into())),
            pin_expires_at: self.now() + 30_000,
            pin_expires_at_mono: self.now() + 30_000,
            generation_frozen_until: 0,
            generation_frozen_until_mono: 0,
            proof_attempts: 0,
            pake_session: Some(pake_session()),
            session_keys: None,
            transcript_hash: None,
            state: PinAvailable,
            created_at: self.now(),
            created_at_mono: self.now(),
            expires_at: self.now() + 600_000,
            expires_at_mono: self.now() + 600_000,
        }
    }

    /// A session `id` from peer `fingerprint` for the intent (`request_id`, hash byte).
    fn peer_session(
        &self,
        id: &str,
        fingerprint: &str,
        request_id: &str,
        intent_hash: u8,
    ) -> PairingSession {
        PairingSession {
            peer_key_fingerprint: fingerprint.into(),
            peer_app_instance_id: format!("app-{fingerprint}"),
            request_id: request_id.into(),
            intent_hash: Some(vec![intent_hash; 32]),
            ..self.session(id)
        }
    }

    fn created(&self, session: PairingSession) {
        assert!(matches!(
            self.store.create(session),
            PairingSessionCreateResult::Created(_)
        ));
    }

    async fn begin_proof(&self, id: &str, generation: i64) -> PairingBeginProofResult {
        self.store
            .begin_proof(id, generation, DEFAULT_GENERATION_GRACE_MILLIS)
            .await
    }

    async fn confirm_peer(&self, id: &str) {
        assert!(matches!(
            self.store
                .complete_proof(id, 1, vec![9; 32], evidence_keys(), vec![5; 8])
                .await,
            PairingCompleteProofResult::Confirmed(_)
        ));
    }

    /// Drives `id` from `PinAvailable` to `Committing`.
    async fn to_committing(&self, id: &str) {
        assert!(matches!(
            self.begin_proof(id, 1).await,
            PairingBeginProofResult::Proceed(_)
        ));
        self.confirm_peer(id).await;
        assert!(matches!(
            self.store.begin_commit(id).await,
            PairingSessionTransitionResult::Success(_)
        ));
    }

    fn new_generation(&self, pin: &str) -> NewGeneration {
        NewGeneration {
            pin: Zeroizing::new(pin.into()),
            pin_expires_at: self.now() + 30_000,
            pin_expires_at_mono: self.now() + 30_000,
            pake_session: pake_session(),
            local_pake_share: vec![6; 8],
            offer_hash: vec![7; 32],
        }
    }

    fn state(&self, id: &str) -> Option<PairingSessionState> {
        self.store.get(id).map(|s| s.state)
    }
}

fn pake_session() -> Arc<Spake2Session> {
    let context = PakeContext::new(&[0; 16], "i".into(), "a".into(), vec![1]).unwrap();
    Arc::new(
        Spake2PakeProvider::new()
            .create_session(PakeRole::Acceptor, "123456", &context)
            .unwrap(),
    )
}

fn evidence_keys() -> PairingSessionKeys {
    derive_session_keys(&[9; 32], &[1; 16])
}

fn with_state(session: &PairingSession, state: PairingSessionState) -> PairingSession {
    PairingSession {
        state,
        ..session.clone()
    }
}

// create: dedup, identity conflict, capacity, collision

#[test]
fn independent_sessions_coexist() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.created(f.session("c"));
    assert_eq!(f.store.active_sessions().len(), 2);
    assert_eq!(f.store.subscribe_ui_sessions().borrow().len(), 2);
}

#[test]
fn creating_while_the_ui_list_is_borrowed_elsewhere_does_not_deadlock() {
    let f = Fixture::new();
    let ui = f.store.subscribe_ui_sessions();
    std::thread::scope(|scope| {
        let borrowed = ui.borrow();
        let writer = scope.spawn(|| f.created(f.session("b")));
        // The writer waits on the watch without holding the store lock.
        while f.store.get("b").is_none() {
            std::thread::yield_now();
        }
        drop(borrowed);
        writer.join().unwrap();
    });
    assert_eq!(ui.borrow().len(), 1);
}

#[test]
fn session_id_is_never_overwritten() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-b", 1));
    assert!(matches!(
        f.store.create(f.peer_session("b", "fp-y", "req-b", 1)),
        PairingSessionCreateResult::SessionIdCollision
    ));
    let initiator = PairingSession {
        role: PakeRole::Initiator,
        ..f.session("b")
    };
    assert!(matches!(
        f.store.create(initiator),
        PairingSessionCreateResult::SessionIdCollision
    ));
    assert_eq!(f.store.get("b").unwrap().peer_key_fingerprint, "fp-x");
}

#[test]
fn byte_identical_intent_retry_is_idempotent() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    match f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)) {
        PairingSessionCreateResult::Duplicate(existing) => {
            assert_eq!(existing.session_id, "b")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(f.store.active_sessions().len(), 1);
}

#[test]
fn same_request_id_with_different_intent_bytes_is_not_duplicate() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    assert!(matches!(
        f.store.create(f.peer_session("b2", "fp-x", "req-1", 8)),
        PairingSessionCreateResult::PeerAlreadyActive(_)
    ));
}

#[test]
fn same_fingerprint_different_request_is_rejected() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 1));
    assert!(matches!(
        f.store.create(f.peer_session("b2", "fp-x", "req-2", 2)),
        PairingSessionCreateResult::PeerAlreadyActive(_)
    ));
}

#[test]
fn same_app_instance_with_different_signing_key_is_identity_conflict() {
    let f = Fixture::new();
    f.created(PairingSession {
        peer_app_instance_id: "app-1".into(),
        ..f.session("b")
    });
    let other_key = PairingSession {
        peer_app_instance_id: "app-1".into(),
        ..f.session("c")
    };
    assert!(matches!(
        f.store.create(other_key),
        PairingSessionCreateResult::IdentityConflict(_)
    ));
}

#[test]
fn capacity_exceeded() {
    let f = Fixture::with(
        4,
        DEFAULT_MAX_INTENT_TOMBSTONES,
        DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
    );
    for i in 0..4 {
        f.created(f.session(&format!("s{i}")));
    }
    assert!(matches!(
        f.store.create(f.session("s4")),
        PairingSessionCreateResult::CapacityExceeded
    ));
}

#[tokio::test]
async fn terminal_session_frees_capacity_and_fingerprint() {
    let f = Fixture::with(
        1,
        DEFAULT_MAX_INTENT_TOMBSTONES,
        DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
    );
    f.created(f.peer_session("b", "fp-x", "req-1", 1));
    f.store.reject("b").await;
    f.created(f.peer_session("b2", "fp-x", "req-new", 2));
}

#[test]
fn initiator_sessions_bypass_incoming_capacity() {
    let f = Fixture::with(
        1,
        DEFAULT_MAX_INTENT_TOMBSTONES,
        DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
    );
    f.created(f.session("in1"));
    f.created(PairingSession {
        role: PakeRole::Initiator,
        ..f.session("out1")
    });
}

// transition graph and evidence

#[tokio::test]
async fn transition_requires_expected_state() {
    let f = Fixture::new();
    f.created(f.session("b"));
    let result = f
        .store
        .transition("b", &[PakeNegotiating], |c| with_state(c, PeerConfirmed))
        .await;
    assert!(matches!(
        result,
        PairingSessionTransitionResult::InvalidState(PinAvailable)
    ));
    assert!(matches!(
        f.store
            .transition("missing", &[PinAvailable], Clone::clone)
            .await,
        PairingSessionTransitionResult::NotFound
    ));
}

#[tokio::test]
async fn cannot_jump_to_trusted_from_pin_available() {
    let f = Fixture::new();
    f.created(f.session("b"));
    let result = f
        .store
        .transition("b", &[PinAvailable], |c| with_state(c, Trusted))
        .await;
    assert!(matches!(
        result,
        PairingSessionTransitionResult::IllegalTransition {
            from: PinAvailable,
            to: Trusted
        }
    ));
    assert_eq!(f.state("b"), Some(PinAvailable));
}

#[tokio::test]
async fn confirmed_requires_cryptographic_evidence() {
    let f = Fixture::new();
    f.created(f.session("b"));
    assert!(matches!(
        f.begin_proof("b", 1).await,
        PairingBeginProofResult::Proceed(_)
    ));
    let result = f
        .store
        .transition("b", &[PakeNegotiating], |c| with_state(c, PeerConfirmed))
        .await;
    assert!(matches!(
        result,
        PairingSessionTransitionResult::EvidenceRequired(PeerConfirmed)
    ));
    assert_eq!(f.state("b"), Some(PakeNegotiating));
}

#[tokio::test]
async fn trusted_is_reachable_only_through_the_full_chain() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.to_committing("b").await;
    assert!(matches!(
        f.store.complete_trust("b", async |_| true).await,
        PairingSessionTransitionResult::Success(_)
    ));
    let trusted = f.store.get("b").unwrap();
    assert_eq!(trusted.state, Trusted);
    assert!(trusted.pin.is_none());
    assert!(trusted.session_keys.is_none());
}

#[tokio::test]
async fn terminal_states_are_absorbing() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.store.reject("b").await;
    let result = f
        .store
        .transition("b", &[Rejected], |c| with_state(c, PinAvailable))
        .await;
    assert!(matches!(
        result,
        PairingSessionTransitionResult::InvalidState(Rejected)
    ));
    assert_eq!(f.state("b"), Some(Rejected));
}

// secret clearing

#[tokio::test]
async fn terminal_transition_releases_secrets() {
    let f = Fixture::new();
    let session = f.session("b");
    let pake: Weak<Spake2Session> = Arc::downgrade(session.pake_session.as_ref().unwrap());
    f.created(session);

    match f.store.fail("b").await {
        PairingSessionTransitionResult::Success(failed) => assert!(failed.pin.is_none()),
        other => panic!("{other:?}"),
    }
    // No holder is left: the PAKE session was dropped, and so zeroized.
    assert!(pake.upgrade().is_none());
}

#[tokio::test]
async fn action_keeping_references_cannot_bypass_secret_release() {
    let f = Fixture::new();
    let keys = Arc::new(evidence_keys());
    let session = PairingSession {
        session_keys: Some(keys.clone()),
        ..f.session("b")
    };
    let pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
    let weak_keys = Arc::downgrade(&keys);
    drop(keys);
    f.created(session);

    // The action tries to carry the secrets into the terminal state.
    let result = f
        .store
        .transition("b", &[PinAvailable], |c| with_state(c, Failed))
        .await;
    match result {
        PairingSessionTransitionResult::Success(failed) => {
            assert!(failed.pin.is_none());
            assert!(failed.session_keys.is_none());
            assert!(failed.pake_session.is_none());
        }
        other => panic!("{other:?}"),
    }
    assert!(pake.upgrade().is_none());
    assert!(weak_keys.upgrade().is_none());
}

// PIN generation lifecycle

#[tokio::test]
async fn begin_proof_freezes_generation_beyond_pin_expiry() {
    let f = Fixture::new();
    f.created(f.session("b"));
    let pin_expires_at = f.now() + 30_000;
    match f.store.begin_proof("b", 1, 15_000).await {
        PairingBeginProofResult::Proceed(session) => {
            assert_eq!(session.state, PakeNegotiating);
            assert_eq!(session.generation_frozen_until, pin_expires_at + 15_000);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn begin_proof_rejects_wrong_generation_expired_pin_and_exhausted_budget() {
    let f = Fixture::new();
    f.created(f.session("wrong-gen"));
    assert!(matches!(
        f.begin_proof("wrong-gen", 2).await,
        PairingBeginProofResult::WrongGeneration
    ));

    f.created(PairingSession {
        proof_attempts: 1,
        ..f.session("exhausted")
    });
    assert!(matches!(
        f.begin_proof("exhausted", 1).await,
        PairingBeginProofResult::AttemptsExhausted
    ));

    f.created(f.session("expired"));
    f.clock.advance(31_000);
    assert!(matches!(
        f.begin_proof("expired", 1).await,
        PairingBeginProofResult::PinExpired
    ));
}

#[tokio::test]
async fn begin_proof_requires_complete_generation() {
    let f = Fixture::new();
    f.created(PairingSession {
        local_pake_share: None,
        ..f.session("no-share")
    });
    f.created(PairingSession {
        offer_hash: None,
        ..f.session("no-offer")
    });
    f.created(PairingSession {
        pake_session: None,
        ..f.session("no-pake")
    });
    for id in ["no-share", "no-offer", "no-pake"] {
        assert!(
            matches!(
                f.begin_proof(id, 1).await,
                PairingBeginProofResult::GenerationNotReady
            ),
            "{id}"
        );
    }
}

#[tokio::test]
async fn complete_proof_revalidates_generation_and_deadline() {
    let f = Fixture::new();
    f.created(f.session("b"));
    assert!(matches!(
        f.store.begin_proof("b", 1, 15_000).await,
        PairingBeginProofResult::Proceed(_)
    ));
    assert!(matches!(
        f.store
            .complete_proof("b", 2, vec![9; 32], evidence_keys(), vec![5; 8])
            .await,
        PairingCompleteProofResult::WrongGeneration
    ));
    f.clock.advance(45_001);
    assert!(matches!(
        f.store
            .complete_proof("b", 1, vec![9; 32], evidence_keys(), vec![5; 8])
            .await,
        PairingCompleteProofResult::DeadlineExceeded
    ));
}

#[tokio::test]
async fn proof_failure_invalidates_generation_immediately() {
    let f = Fixture::new();
    let session = f.session("b");
    let pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
    f.created(session);
    assert!(matches!(
        f.begin_proof("b", 1).await,
        PairingBeginProofResult::Proceed(_)
    ));

    match f.store.record_proof_failure("b").await {
        PairingSessionTransitionResult::Success(failed) => {
            assert_eq!(failed.state, PinAvailable);
            assert_eq!(failed.proof_attempts, 1);
            assert!(failed.pin.is_none());
            assert!(!failed.is_pin_usable(f.now()));
        }
        other => panic!("{other:?}"),
    }
    assert!(pake.upgrade().is_none());
    assert!(matches!(
        f.begin_proof("b", 1).await,
        PairingBeginProofResult::AttemptsExhausted
    ));
}

#[tokio::test]
async fn rotate_generation_publishes_complete_generation_atomically() {
    let f = Fixture::new();
    let session = PairingSession {
        proof_attempts: 1,
        ..f.session("b")
    };
    let old_pake = Arc::downgrade(session.pake_session.as_ref().unwrap());
    f.created(session);

    let generation = f.new_generation("654321");
    let new_pake = generation.pake_session.clone();
    match f.store.rotate_generation("b", 1, generation).await {
        PairingRotateResult::Rotated(rotated) => {
            assert_eq!(rotated.token_generation, 2);
            assert_eq!(rotated.proof_attempts, 0);
            assert_eq!(rotated.pin.as_deref().map(String::as_str), Some("654321"));
            assert_eq!(rotated.pin_expires_at, f.now() + 30_000);
            assert_eq!(rotated.local_pake_share, Some(vec![6; 8]));
            assert_eq!(rotated.offer_hash, Some(vec![7; 32]));
            assert!(Arc::ptr_eq(
                rotated.pake_session.as_ref().unwrap(),
                &new_pake
            ));
        }
        other => panic!("{other:?}"),
    }
    assert!(old_pake.upgrade().is_none());
    assert!(matches!(
        f.begin_proof("b", 2).await,
        PairingBeginProofResult::Proceed(_)
    ));
}

#[tokio::test]
async fn rotation_rejects_stale_generation() {
    let f = Fixture::new();
    f.created(f.session("b"));
    assert!(matches!(
        f.store
            .rotate_generation("b", 0, f.new_generation("654321"))
            .await,
        PairingRotateResult::StaleGeneration
    ));
}

#[tokio::test]
async fn rotation_is_refused_while_generation_is_frozen() {
    let f = Fixture::new();
    f.created(f.session("b"));
    assert!(matches!(
        f.store.begin_proof("b", 1, 15_000).await,
        PairingBeginProofResult::Proceed(_)
    ));
    assert!(matches!(
        f.store
            .rotate_generation("b", 1, f.new_generation("654321"))
            .await,
        PairingRotateResult::Frozen
    ));
    // The freeze ends at pin_expires_at + grace, 45 s after creation.
    f.clock.advance(45_001);
    assert!(matches!(
        f.store
            .rotate_generation("b", 1, f.new_generation("654321"))
            .await,
        PairingRotateResult::Rotated(_)
    ));
}

#[tokio::test]
async fn rotating_one_session_does_not_change_another() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.created(f.session("c"));
    f.store
        .rotate_generation("b", 1, f.new_generation("999999"))
        .await;
    let c = f.store.get("c").unwrap();
    assert_eq!(c.token_generation, 1);
    assert_eq!(c.pin.as_deref().map(String::as_str), Some("123456"));
}

// lifecycle and concurrency

#[tokio::test]
async fn completing_one_session_does_not_affect_another() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.created(f.session("c"));
    f.store.reject("b").await;
    let c = f.store.get("c").unwrap();
    assert_eq!(c.state, PinAvailable);
    assert!(c.pin.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_transitions_produce_one_terminal_state() {
    for _ in 0..50 {
        let f = Arc::new(Fixture::new());
        f.created(f.session("b"));
        let (a, b) = (f.clone(), f.clone());
        let (reject, cancel) = tokio::join!(
            tokio::spawn(async move { a.store.reject("b").await }),
            tokio::spawn(async move { b.store.cancel("b").await }),
        );
        let results = [reject.unwrap(), cancel.unwrap()];
        let successes = results
            .iter()
            .filter(|r| matches!(r, PairingSessionTransitionResult::Success(_)))
            .count();
        let invalid = results
            .iter()
            .filter(|r| matches!(r, PairingSessionTransitionResult::InvalidState(_)))
            .count();
        assert_eq!((successes, invalid), (1, 1));
        assert!(f.state("b").unwrap().is_terminal());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trust_side_effects_and_terminal_transition_are_serialized_against_reject() {
    let f = Arc::new(Fixture::new());
    f.created(f.session("b"));
    f.to_committing("b").await;

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let side_effects = Arc::new(AtomicUsize::new(0));
    let trust = {
        let (f, side_effects) = (f.clone(), side_effects.clone());
        tokio::spawn(async move {
            f.store
                .complete_trust("b", async |_| {
                    started_tx.send(()).unwrap();
                    release_rx.await.unwrap();
                    side_effects.fetch_add(1, Ordering::SeqCst);
                    true
                })
                .await
        })
    };
    started_rx.await.unwrap();
    let reject = {
        let f = f.clone();
        tokio::spawn(async move { f.store.reject("b").await })
    };
    tokio::task::yield_now().await;
    release_tx.send(()).unwrap();

    assert!(matches!(
        trust.await.unwrap(),
        PairingSessionTransitionResult::Success(_)
    ));
    assert!(matches!(
        reject.await.unwrap(),
        PairingSessionTransitionResult::InvalidState(Trusted)
    ));
    assert_eq!(side_effects.load(Ordering::SeqCst), 1);
    assert_eq!(f.state("b"), Some(Trusted));
}

#[tokio::test]
async fn refused_trust_side_effect_leaves_state_unchanged() {
    let f = Fixture::new();
    f.created(f.session("b"));
    f.to_committing("b").await;
    assert!(matches!(
        f.store.complete_trust("b", async |_| false).await,
        PairingSessionTransitionResult::ActionFailed
    ));
    assert_eq!(f.state("b"), Some(Committing));
}

#[tokio::test]
async fn expire_due_sessions() {
    let f = Fixture::new();
    f.created(PairingSession {
        expires_at: f.now() + 1_000,
        expires_at_mono: f.now() + 1_000,
        ..f.session("soon")
    });
    f.created(PairingSession {
        expires_at: f.now() + 100_000,
        expires_at_mono: f.now() + 100_000,
        ..f.session("later")
    });
    f.clock.advance(5_000);
    let expired: Vec<String> = f
        .store
        .expire_due_sessions()
        .await
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(expired, ["soon"]);
    assert_eq!(f.state("soon"), Some(Expired));
    assert_eq!(f.state("later"), Some(PinAvailable));
}

#[tokio::test]
async fn remove_terminal_refuses_active_sessions() {
    let f = Fixture::new();
    f.created(f.session("b"));
    assert!(!f.store.remove_terminal("b"));
    f.store.reject("b").await;
    assert!(f.store.remove_terminal("b"));
    assert!(f.store.get("b").is_none());
}

#[tokio::test]
async fn prune_terminal_keeps_recent_and_active() {
    let f = Fixture::new();
    f.created(f.session("old"));
    f.created(f.session("active"));
    f.store.reject("old").await;
    f.clock.advance(60_000);
    f.store.prune_terminal(30_000);
    assert!(f.store.get("old").is_none());
    assert_eq!(f.state("active"), Some(PinAvailable));
}

#[test]
fn pin_usability_window_and_grace_freeze() {
    let f = Fixture::new();
    let base = f.session("b");
    assert!(base.is_pin_usable(f.now()));
    assert!(!base.is_pin_usable(base.pin_expires_at));
    let frozen = PairingSession {
        generation_frozen_until: base.pin_expires_at + 15_000,
        generation_frozen_until_mono: base.pin_expires_at_mono + 15_000,
        ..base.clone()
    };
    assert!(frozen.is_pin_usable(base.pin_expires_at + 1_000));
    assert!(!frozen.is_pin_usable(base.pin_expires_at + 15_000));
}

#[tokio::test]
async fn monotonic_clock_isolates_session_deadlines_from_wall_clock_rollback() {
    let wall = ManualClock::default();
    let mono = ManualClock::default();
    wall.advance(1_700_000_000_000);
    mono.advance(10_000);
    let store = PairingSessionStore::with_defaults(wall.clock()).with_monotonic_clock(mono.clock());
    let f = Fixture::new();
    let mut session = f.session("mono-s1");
    session.created_at = wall.clock()();
    session.created_at_mono = mono.clock()();
    session.pin_expires_at = wall.clock()() + 30_000;
    session.pin_expires_at_mono = mono.clock()() + 30_000;
    session.expires_at = wall.clock()() + 600_000;
    session.expires_at_mono = mono.clock()() + 600_000;
    assert!(matches!(
        store.create(session),
        PairingSessionCreateResult::Created(_)
    ));

    // Roll wall clock backward by 1 hour: PIN expiry and session expiry still follow monotonic time.
    wall.advance(-3_600_000);
    mono.advance(30_000);
    assert!(matches!(
        store.begin_proof("mono-s1", 1, 15_000).await,
        PairingBeginProofResult::PinExpired
    ));

    // Advance monotonic clock past session TTL while wall clock stays 1 hour behind.
    mono.advance(570_000);
    let expired = store.expire_due_sessions().await;
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].session_id, "mono-s1");
}

// consumed-intent replay protection

#[tokio::test]
async fn replay_of_terminated_intent_is_consumed() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    f.store.reject("b").await;
    assert!(matches!(
        f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
        PairingSessionCreateResult::IntentConsumed
    ));
}

#[tokio::test]
async fn dismissing_terminal_card_keeps_replay_record() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    f.store.reject("b").await;
    assert!(f.store.remove_terminal("b"));
    assert!(matches!(
        f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
        PairingSessionCreateResult::IntentConsumed
    ));
}

#[tokio::test]
async fn trusted_intent_cannot_be_replayed() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    f.to_committing("b").await;
    f.store.complete_trust("b", async |_| true).await;
    assert!(matches!(
        f.store.create(f.peer_session("b2", "fp-x", "req-1", 7)),
        PairingSessionCreateResult::IntentConsumed
    ));
}

#[tokio::test]
async fn fresh_intent_from_same_peer_is_allowed_after_terminal_state() {
    let f = Fixture::new();
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    f.store.reject("b").await;
    f.created(f.peer_session("b2", "fp-x", "req-2", 8));
}

#[tokio::test]
async fn tombstone_expires_after_ttl() {
    let f = Fixture::with(
        DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
        DEFAULT_MAX_INTENT_TOMBSTONES,
        1_000,
    );
    f.created(f.peer_session("b", "fp-x", "req-1", 7));
    f.store.reject("b").await;
    f.clock.advance(1_001);
    f.created(f.peer_session("b2", "fp-x", "req-1", 7));
}

#[tokio::test]
async fn tombstone_index_is_bounded() {
    let f = Fixture::with(
        DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS,
        2,
        DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS,
    );
    for i in 0..3u8 {
        let id = format!("s{i}");
        f.created(f.peer_session(&id, &format!("fp-{id}"), &format!("req-{id}"), i));
        f.clock.advance(1);
        f.store.reject(&id).await;
        f.clock.advance(1);
    }
    // The oldest record was evicted; the newest still blocks a replay.
    f.created(f.peer_session("r0", "fp-s0", "req-s0", 0));
    assert!(matches!(
        f.store.create(f.peer_session("r2", "fp-s2", "req-s2", 2)),
        PairingSessionCreateResult::IntentConsumed
    ));
}

#[test]
fn ui_snapshot_exposes_sanitized_state_only() {
    let f = Fixture::new();
    let fingerprint = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
    f.created(PairingSession {
        peer_key_fingerprint: fingerprint.into(),
        ..f.session("b")
    });
    let ui = f.store.subscribe_ui_sessions().borrow().clone();
    assert_eq!(ui.len(), 1);
    assert_eq!(ui[0].session_id, "b");
    assert_eq!(ui[0].pin.as_deref(), Some("123456"));
    assert_eq!(ui[0].peer_key_fingerprint_display, "aabbccdd");
    assert_eq!(ui[0].state, PinAvailable);
}

#[tokio::test]
async fn cancel_qr_sessions_skips_committing_and_filters_by_token_id() {
    let f = Fixture::new();
    let token_a = [0xA1; 8];
    let token_b = [0xB2; 8];

    let qr_a_waiting = PairingSession {
        mode: crate::pairing::session::PairingMode::Qr,
        qr_token_id: Some(token_a),
        ..f.session("qr-a-wait")
    };
    let qr_a_committing = PairingSession {
        mode: crate::pairing::session::PairingMode::Qr,
        qr_token_id: Some(token_a),
        ..f.session("qr-a-commit")
    };
    let qr_b_waiting = PairingSession {
        mode: crate::pairing::session::PairingMode::Qr,
        qr_token_id: Some(token_b),
        ..f.session("qr-b-wait")
    };
    f.created(qr_a_waiting);
    f.created(qr_a_committing);
    f.created(qr_b_waiting);
    f.to_committing("qr-a-commit").await;

    // QR sessions are hidden from manual PIN UI cards.
    assert!(f.store.subscribe_ui_sessions().borrow().is_empty());

    // Cancelling token A aborts only pre-commit token A sessions, leaving committing and token B untouched.
    let cancelled_a = f.store.cancel_qr_sessions_for_token(&token_a).await;
    assert_eq!(cancelled_a, vec!["qr-a-wait"]);
    assert_eq!(f.store.get("qr-a-wait").unwrap().state, Cancelled);
    assert_eq!(f.store.get("qr-a-commit").unwrap().state, Committing);
    assert_eq!(f.store.get("qr-b-wait").unwrap().state, PinAvailable);

    // Closing the QR screen cancels remaining pre-commit QR sessions, never Committing ones.
    let cancelled_all = f.store.cancel_active_qr_sessions().await;
    assert_eq!(cancelled_all, vec!["qr-b-wait"]);
    assert_eq!(f.store.get("qr-b-wait").unwrap().state, Cancelled);
    assert_eq!(f.store.get("qr-a-commit").unwrap().state, Committing);
}
