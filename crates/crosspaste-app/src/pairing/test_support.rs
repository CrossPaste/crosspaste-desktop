//! Builders shared by the pairing service tests, the route tests, and the pair command tests.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingQrIntentV3, PairingV3ErrorCode,
};
use crosspaste_core::net::fail::FailResponse;

use crosspaste_core::app_info::AppInfo;
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::Spake2PakeProvider;

use super::acceptance_window::{PairingAcceptanceWindow, WindowOpenSource};
use super::error_mapping::to_standard_error_code;
use super::lock;
use super::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3StartResult, PairingV3Timings,
};
use super::rate_limiter::{DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS, PairingRateLimiter};
use super::receipt_cache::PairingReceiptCache;
use super::session::PairingSessionUiState;
use super::session_state::PairingSessionState;
use super::session_store::PairingSessionStore;
use super::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crate::net::HostAndPort;
use crate::net::client_api::pairing_v3::{BoxFuture, PairingV3Transport};
use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::secure::SecureStore;
use crosspaste_storage::Database;
use crosspaste_storage::secure::SqlSecureDao;

pub const ACCEPTOR_ID: &str = "acceptor-app";
pub const INITIATOR_ID: &str = "initiator-app";

pub struct Options {
    pub timings: PairingV3Timings,
    pub max_proof_failures: u32,
    pub max_attempts_per_key: usize,
    pub v3_enabled: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timings: PairingV3Timings::default(),
            max_proof_failures: MAX_ACCEPTOR_PROOF_FAILURES,
            max_attempts_per_key: 10,
            v3_enabled: true,
        }
    }
}

/// One endpoint with an open acceptance window.
pub fn service(
    app_instance_id: &str,
    options: Options,
    transport: Arc<dyn PairingV3Transport>,
) -> (
    Arc<PairingProtocolV3Service>,
    Arc<SqlSecureDao>,
    Arc<SecureKeyPair>,
) {
    let clock = system_clock();
    let secure_io = Arc::new(SqlSecureDao::new(Arc::new(
        Database::open_in_memory().expect("in-memory database"),
    )));
    let key_pair = Arc::new(SecureKeyPair::generate());
    let window = Arc::new(PairingAcceptanceWindow::new(
        options.max_proof_failures,
        clock.clone(),
    ));
    window.open(WindowOpenSource::Local, 60_000);
    let enabled = options.v3_enabled;
    let service = Arc::new(PairingProtocolV3Service::new(
        AppInfo {
            app_instance_id: app_instance_id.into(),
            app_version: "1.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: format!("{app_instance_id} user"),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        transport,
        Arc::new(Spake2PakeProvider::new()),
        Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
        Arc::new(PairingRateLimiter::new(
            options.max_attempts_per_key,
            DEFAULT_MAX_GLOBAL,
            DEFAULT_WINDOW_MILLIS,
            clock.clone(),
        )),
        Arc::new(SecureStore::new(key_pair.clone(), secure_io.clone())),
        Arc::new(PairingSessionStore::with_defaults(clock.clone())),
        window,
        Arc::new(move || enabled),
        options.timings,
        clock,
    ));
    (service, secure_io, key_pair)
}

/// Routes the initiator's calls into the acceptor service as the HTTP routes do, with switches
/// to lose or alter traffic. Without a peer every call is refused.
#[derive(Default)]
pub struct PeerTransport {
    pub peer: OnceLock<Arc<PairingProtocolV3Service>>,
    pub unreachable: AtomicBool,
    /// The proof reaches the acceptor, but its response is lost.
    pub drop_proof_response: AtomicBool,
    /// How many upcoming commits fail in transport before reaching the acceptor.
    pub failing_commits: AtomicU32,
    pub commits_sent: AtomicU32,
    pub tamper_offer: Mutex<Option<fn(&mut PairingOfferV3)>>,
    pub tamper_ack: AtomicBool,
}

impl PeerTransport {
    pub fn peer(&self) -> ClientApiResult<&Arc<PairingProtocolV3Service>> {
        match self.peer.get() {
            Some(peer) if !self.unreachable.load(Ordering::SeqCst) => Ok(peer),
            _ => Err(ClientApiError::ConnectionRefused),
        }
    }
}

/// What the route answers for a refused step.
pub fn wire<T>(result: Result<T, PairingV3ErrorCode>) -> ClientApiResult<T> {
    result.map_err(|code| {
        let standard = to_standard_error_code(code);
        ClientApiError::Failure(FailResponse {
            error_code: standard.code(),
            message: standard.name().into(),
        })
    })
}

impl PairingV3Transport for PeerTransport {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move {
            let mut offer = wire(
                self.peer()?
                    .handle_intent(intent, INITIATOR_ID, Some("10.0.0.2"))
                    .await,
            )?;
            if let Some(tamper) = *lock(&self.tamper_offer) {
                tamper(&mut offer);
            }
            Ok(offer)
        })
    }

    fn send_qr_intent<'a>(
        &'a self,
        intent: &'a PairingQrIntentV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move {
            let mut offer = wire(
                self.peer()?
                    .handle_qr_intent(intent, INITIATOR_ID, Some("10.0.0.2"))
                    .await,
            )?;
            if let Some(tamper) = *lock(&self.tamper_offer) {
                tamper(&mut offer);
            }
            Ok(offer)
        })
    }

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async move {
            let response = wire(
                self.peer()?
                    .handle_proof(proof, INITIATOR_ID, Some("10.0.0.2"))
                    .await,
            );
            if self.drop_proof_response.load(Ordering::SeqCst) {
                return Err(ClientApiError::UnknownError);
            }
            response
        })
    }

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        Box::pin(async move {
            self.commits_sent.fetch_add(1, Ordering::SeqCst);
            let failing = self.failing_commits.load(Ordering::SeqCst);
            if failing > 0 {
                self.failing_commits.store(failing - 1, Ordering::SeqCst);
                return Err(ClientApiError::RequestTimeout);
            }
            let mut ack = wire(self.peer()?.handle_commit(commit, INITIATOR_ID).await)?;
            if self.tamper_ack.load(Ordering::SeqCst) {
                ack.receipt_mac[0] ^= 1;
            }
            Ok(ack)
        })
    }

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async move { wire(self.peer()?.handle_cancel(cancel, INITIATOR_ID).await) })
    }
}

/// An initiator service wired to an acceptor service.
pub struct Pair {
    pub acceptor: Arc<PairingProtocolV3Service>,
    pub acceptor_io: Arc<SqlSecureDao>,
    pub acceptor_keys: Arc<SecureKeyPair>,
    pub initiator: Arc<PairingProtocolV3Service>,
    pub initiator_io: Arc<SqlSecureDao>,
    pub initiator_keys: Arc<SecureKeyPair>,
    pub transport: Arc<PeerTransport>,
    pub to: HostAndPort,
}

pub fn pair(acceptor_options: Options) -> Pair {
    let (acceptor, secure_io, acceptor_keys) = service(
        ACCEPTOR_ID,
        acceptor_options,
        Arc::new(PeerTransport::default()),
    );
    let transport = Arc::new(PeerTransport::default());
    let _ = transport.peer.set(acceptor.clone());
    let (initiator, initiator_io, initiator_keys) =
        service(INITIATOR_ID, Options::default(), transport.clone());
    Pair {
        acceptor,
        acceptor_io: secure_io,
        acceptor_keys,
        initiator,
        initiator_io,
        initiator_keys,
        transport,
        to: HostAndPort::new("10.0.0.1", 13129),
    }
}

impl Pair {
    pub async fn start(&self) -> PairingV3StartResult {
        self.initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &self.to)
            .await
    }

    /// Starts a session and returns its id and token generation.
    pub async fn started(&self) -> (String, i64) {
        match self.start().await {
            PairingV3StartResult::Started {
                session_id,
                token_generation,
                ..
            } => (session_id, token_generation),
            other => panic!("not started: {other:?}"),
        }
    }

    pub async fn submit(&self, session_id: &str, pin: &str) -> PairingV3PinResult {
        self.initiator.submit_pin(session_id, pin, &self.to).await
    }

    /// The acceptor's active card for the initiator, else its latest one.
    pub fn acceptor_card(&self) -> Option<PairingSessionUiState> {
        let store = self.acceptor.session_store();
        let cards: Vec<_> = store
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .filter(|card| card.peer_app_instance_id == INITIATOR_ID)
            .cloned()
            .collect();
        cards
            .iter()
            .find(|card| !card.state.is_terminal())
            .or(cards.last())
            .cloned()
    }

    pub fn displayed_pin(&self) -> String {
        let card = self.acceptor_card().expect("no acceptor card");
        card.pin.expect("the acceptor card shows no PIN")
    }

    pub fn initiator_state(&self, session_id: &str) -> PairingSessionState {
        self.initiator
            .session_store()
            .get(session_id)
            .unwrap()
            .state
    }

    pub async fn wait_for_acceptor(&self, done: impl Fn(&PairingSessionUiState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.acceptor_card().is_some_and(|card| done(&card)) {
            assert!(
                Instant::now() < deadline,
                "timed out: {:?}",
                self.acceptor_card()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
