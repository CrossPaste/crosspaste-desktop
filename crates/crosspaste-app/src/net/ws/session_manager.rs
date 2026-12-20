//! Tracks pending handshakes and the current authenticated connection per peer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::concurrency::lock;

use super::delivery::{OutgoingPaste, SessionCapabilities};

/// Window during which simultaneous opposite-direction handshakes for the same peer are
/// resolved deterministically by comparing handshake `session_id`s (Kotlin `#5388`).
pub(super) const SIMULTANEOUS_HANDSHAKE_WINDOW: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionDirection {
    Inbound,
    Outbound,
}

type PauseListener = Box<dyn Fn() -> bool + Send + Sync>;
type OpenedListener = Box<dyn Fn(&str) -> bool + Send + Sync>;

pub struct WsSessionManager {
    state: Mutex<State>,
    finished: Notify,
    changes: broadcast::Sender<SessionChange>,
    probe_tx: watch::Sender<u64>,
    notices: mpsc::Sender<PeerNotice>,
    notice_receiver: Mutex<Option<mpsc::Receiver<PeerNotice>>>,
    on_paused_listeners: Mutex<Vec<PauseListener>>,
    on_opened_listeners: Mutex<Vec<OpenedListener>>,
}

/// Tracks authenticated inbound frames and outgoing data-transfer progress on a live session
/// so heartbeat liveness probes can distinguish a busy link from a stalled/dead socket.
#[derive(Default)]
pub(super) struct SessionActivity {
    inbound_frames: AtomicU64,
    outbound_transfer_chunks: AtomicU64,
}

impl SessionActivity {
    pub(super) fn record_inbound(&self) {
        self.inbound_frames.fetch_add(1, Ordering::Release);
    }

    pub(super) fn record_outbound_transfer(&self) {
        self.outbound_transfer_chunks
            .fetch_add(1, Ordering::Release);
    }

    pub(super) fn snapshot(&self) -> (u64, u64) {
        (
            self.inbound_frames.load(Ordering::Acquire),
            self.outbound_transfer_chunks.load(Ordering::Acquire),
        )
    }
}

/// A device lifecycle message an authenticated peer sent over its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerNotice {
    /// `notify_exit`: the peer is going offline on `session_id`.
    Exit { peer: String, session_id: u64 },
    /// `notify_remove`: the peer removed this device.
    Remove(String),
}

/// Notices are rare; a peer flooding them only loses its own.
const NOTICE_CAPACITY: usize = 64;

#[derive(Clone)]
pub enum SessionChange {
    Opened(String),
    Closed(String),
}

impl Default for WsSessionManager {
    fn default() -> Self {
        let (notices, notice_receiver) = mpsc::channel(NOTICE_CAPACITY);
        let (probe_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::default(),
            finished: Notify::new(),
            changes: broadcast::channel(128).0,
            probe_tx,
            notices,
            notice_receiver: Mutex::new(Some(notice_receiver)),
            on_paused_listeners: Mutex::default(),
            on_opened_listeners: Mutex::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Session {
    pub(super) id: u64,
    pub(super) capabilities: SessionCapabilities,
    pub(super) outgoing: mpsc::Sender<OutgoingPaste>,
    pub(super) activity: Arc<SessionActivity>,
    pub(super) is_tls: bool,
    direction: SessionDirection,
    handshake_session_id: String,
    registered_at: Instant,
}

#[derive(Default)]
struct State {
    stopped: bool,
    paused: bool,
    next_id: u64,
    connections: HashMap<u64, Option<oneshot::Sender<()>>>,
    outbound: HashMap<String, u64>,
    current: HashMap<String, Session>,
}

impl WsSessionManager {
    /// Registers a listener invoked synchronously when the manager pauses or stops.
    /// Return `false` from the callback once its target has been dropped so it is pruned.
    pub(crate) fn add_on_paused_listener(
        &self,
        listener: impl Fn() -> bool + Send + Sync + 'static,
    ) {
        lock(&self.on_paused_listeners).push(Box::new(listener));
    }

    /// Registers a listener invoked synchronously when an authenticated session opens for a peer.
    /// Return `false` from the callback once its target has been dropped so it is pruned.
    pub(crate) fn add_on_session_opened_listener(
        &self,
        listener: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        lock(&self.on_opened_listeners).push(Box::new(listener));
    }

    fn notify_paused(&self) {
        let mut listeners = lock(&self.on_paused_listeners);
        listeners.retain(|listener| listener());
    }

    fn notify_opened(&self, peer: &str) {
        let mut listeners = lock(&self.on_opened_listeners);
        listeners.retain(|listener| listener(peer));
    }

    /// Whether new handshakes and session registrations are currently accepted.
    pub fn is_accepting_sessions(&self) -> bool {
        let state = lock(&self.state);
        !state.stopped && !state.paused
    }

    /// Whether the session manager is currently paused (as opposed to permanently stopped).
    pub fn is_paused(&self) -> bool {
        let state = lock(&self.state);
        state.paused && !state.stopped
    }

    pub(super) fn reserve(
        self: &Arc<Self>,
        peer: String,
        outbound: bool,
    ) -> Option<(Connection, oneshot::Receiver<()>)> {
        let mut state = lock(&self.state);
        if state.stopped
            || state.paused
            || (outbound
                && (state.outbound.contains_key(&peer) || state.current.contains_key(&peer)))
        {
            return None;
        }
        let id = state.next_id;
        state.next_id += 1;
        let (stop, stopped) = oneshot::channel();
        state.connections.insert(id, Some(stop));
        if outbound {
            state.outbound.insert(peer.clone(), id);
        }
        Some((
            Connection {
                sessions: self.clone(),
                peer,
                id,
            },
            stopped,
        ))
    }

    /// Stops accepting new sessions or handshakes, cancels all in-flight dials/handshakes,
    /// and closes all active sessions until [`Self::resume`] is called (Kotlin `#5346`).
    pub async fn pause(&self) {
        {
            let mut state = lock(&self.state);
            state.paused = true;
            for stop in state.connections.values_mut().filter_map(Option::take) {
                let _ = stop.send(());
            }
        }
        self.notify_paused();
        loop {
            let finished = self.finished.notified();
            if lock(&self.state).connections.is_empty() {
                return;
            }
            finished.await;
        }
    }

    /// Re-enables accepting WebSocket handshakes and session registrations after [`Self::pause`].
    pub fn resume(&self) {
        let mut state = lock(&self.state);
        if !state.stopped {
            state.paused = false;
        }
    }

    pub async fn stop(&self) {
        {
            let mut state = lock(&self.state);
            state.stopped = true;
            for stop in state.connections.values_mut().filter_map(Option::take) {
                let _ = stop.send(());
            }
        }
        self.notify_paused();
        loop {
            let finished = self.finished.notified();
            if lock(&self.state).connections.is_empty() {
                return;
            }
            finished.await;
        }
    }

    pub fn is_connected(&self, peer: &str) -> bool {
        lock(&self.state).current.contains_key(peer)
    }

    /// Returns a monotonic local identifier for the peer's currently active session, if any.
    /// Changes whenever the session drops or is replaced.
    pub fn current_session_id(&self, peer: &str) -> Option<u64> {
        lock(&self.state)
            .current
            .get(peer)
            .map(|session| session.id)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SessionChange> {
        self.changes.subscribe()
    }

    /// Triggers an immediate keepalive ping on every active WebSocket session (used after
    /// system wake so half-open sockets fail promptly and reconnect without dropping live ones).
    pub fn probe_all(&self) {
        self.probe_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    pub(super) fn subscribe_probe(&self) -> watch::Receiver<u64> {
        self.probe_tx.subscribe()
    }

    /// The peers' lifecycle notices. Only the first caller (the sync manager) gets them.
    pub fn take_notices(&self) -> Option<mpsc::Receiver<PeerNotice>> {
        lock(&self.notice_receiver).take()
    }

    pub(super) fn notice(&self, notice: PeerNotice) {
        if let Err(error) = self.notices.try_send(notice) {
            tracing::warn!(%error, "Dropped a WebSocket lifecycle notice");
        }
    }

    pub(super) fn session(&self, peer: &str) -> Option<Session> {
        lock(&self.state).current.get(peer).cloned()
    }

    pub(super) fn close_session_if_id(&self, peer: &str, session_id: u64) {
        let mut state = lock(&self.state);
        let matches = state
            .current
            .get(peer)
            .is_some_and(|session| session.id == session_id);
        if !matches {
            return;
        }
        state.current.remove(peer);
        if let Some(stop) = state
            .connections
            .get_mut(&session_id)
            .and_then(Option::take)
        {
            let _ = stop.send(());
        }
        let _ = self.changes.send(SessionChange::Closed(peer.to_owned()));
    }

    pub fn close_peer(&self, peer: &str) {
        let mut state = lock(&self.state);
        let current = state.current.remove(peer);
        let ids = [
            current.as_ref().map(|session| session.id),
            state.outbound.get(peer).copied(),
        ];
        for id in ids.into_iter().flatten() {
            if let Some(stop) = state.connections.get_mut(&id).and_then(Option::take) {
                let _ = stop.send(());
            }
        }
        if current.is_some() {
            let _ = self.changes.send(SessionChange::Closed(peer.to_owned()));
        }
    }

    /// Closes the active session for `peer` only if it is a plaintext (`ws://`) session.
    /// Returns `true` if a plaintext session was closed.
    pub(crate) fn close_plaintext_peer(&self, peer: &str) -> bool {
        let mut state = lock(&self.state);
        if !state
            .current
            .get(peer)
            .is_some_and(|session| !session.is_tls)
        {
            return false;
        }
        let Some(current) = state.current.remove(peer) else {
            return false;
        };
        if let Some(stop) = state
            .connections
            .get_mut(&current.id)
            .and_then(Option::take)
        {
            let _ = stop.send(());
        }
        let _ = self.changes.send(SessionChange::Closed(peer.to_owned()));
        true
    }

    pub(crate) fn is_session_tls(&self, peer: &str) -> Option<bool> {
        lock(&self.state)
            .current
            .get(peer)
            .map(|session| session.is_tls)
    }

    #[cfg(test)]
    pub(super) fn connection_counts(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.connections.len(), state.outbound.len())
    }

    #[cfg(test)]
    pub(super) fn current_handshake_session_id(&self, peer: &str) -> Option<String> {
        lock(&self.state)
            .current
            .get(peer)
            .map(|session| session.handshake_session_id.clone())
    }

    #[cfg(test)]
    pub(crate) fn register_test_session(
        self: &Arc<Self>,
        peer: &str,
        is_tls: bool,
    ) -> TestWsSession {
        let (outgoing, outgoing_rx) = mpsc::channel(1);
        let (connection, stopped) = self
            .reserve(peer.to_owned(), false)
            .expect("test session manager should accept reservations");
        assert!(
            connection.register(
                SessionCapabilities::default(),
                outgoing,
                Arc::new(SessionActivity::default()),
                is_tls,
                SessionDirection::Inbound,
                format!("test-session-{peer}"),
                true,
            ),
            "test session registration should succeed"
        );
        TestWsSession {
            _connection: connection,
            _outgoing_rx: outgoing_rx,
            _stopped: stopped,
        }
    }
}

#[cfg(test)]
pub(crate) struct TestWsSession {
    _connection: Connection,
    _outgoing_rx: mpsc::Receiver<OutgoingPaste>,
    _stopped: oneshot::Receiver<()>,
}

/// Deterministic tie-breaker for simultaneous opposite-direction handshakes (e.g. when a
/// non-preferred peer's grace-period fallback crosses the preferred initiator's handshake).
/// Both sides observe identical handshake `session_id`s on both connections, so keeping the
/// lexicographically larger ID guarantees both peers retain the same socket instead of each
/// closing the one the other kept. Same-direction reconnects and stale sessions outside
/// [`SIMULTANEOUS_HANDSHAKE_WINDOW`] always replace cleanly.
fn should_prefer_existing_on_collision(
    state: &State,
    existing: &Session,
    incoming_direction: SessionDirection,
    incoming_handshake_session_id: &str,
    now: Instant,
) -> bool {
    if !state
        .connections
        .get(&existing.id)
        .is_some_and(Option::is_some)
    {
        return false;
    }
    if existing.direction == incoming_direction {
        return false;
    }
    if now.saturating_duration_since(existing.registered_at) > SIMULTANEOUS_HANDSHAKE_WINDOW {
        return false;
    }
    existing.handshake_session_id.as_str() > incoming_handshake_session_id
}

pub(super) struct Connection {
    sessions: Arc<WsSessionManager>,
    peer: String,
    id: u64,
}

impl Connection {
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn register(
        &self,
        capabilities: SessionCapabilities,
        outgoing: mpsc::Sender<OutgoingPaste>,
        activity: Arc<SessionActivity>,
        is_tls: bool,
        direction: SessionDirection,
        handshake_session_id: String,
        replace_existing: bool,
    ) -> bool {
        {
            let mut state = lock(&self.sessions.state);
            if state.stopped
                || state.paused
                || !state.connections.get(&self.id).is_some_and(Option::is_some)
            {
                return false;
            }
            let now = Instant::now();
            if let Some(current) = state.current.get(&self.peer) {
                if !replace_existing {
                    return false;
                }
                if should_prefer_existing_on_collision(
                    &state,
                    current,
                    direction,
                    &handshake_session_id,
                    now,
                ) {
                    tracing::info!(
                        peer = %self.peer,
                        existing_session_id = %current.handshake_session_id,
                        incoming_session_id = %handshake_session_id,
                        "Rejected duplicate concurrent WebSocket session registration"
                    );
                    return false;
                }
            }
            let session = Session {
                id: self.id,
                capabilities,
                outgoing,
                activity,
                is_tls,
                direction,
                handshake_session_id,
                registered_at: now,
            };
            if let Some(old) = state.current.insert(self.peer.clone(), session)
                && let Some(stop) = state.connections.get_mut(&old.id).and_then(Option::take)
            {
                let _ = stop.send(());
            }
            let _ = self
                .sessions
                .changes
                .send(SessionChange::Opened(self.peer.clone()));
        }
        self.sessions.notify_opened(&self.peer);
        true
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = lock(&self.sessions.state);
        if state
            .current
            .get(&self.peer)
            .is_some_and(|session| session.id == self.id)
        {
            state.current.remove(&self.peer);
            let _ = self
                .sessions
                .changes
                .send(SessionChange::Closed(self.peer.clone()));
        }
        if state.outbound.get(&self.peer) == Some(&self.id) {
            state.outbound.remove(&self.peer);
        }
        state.connections.remove(&self.id);
        self.sessions.finished.notify_waiters();
    }
}
