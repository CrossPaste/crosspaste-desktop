//! Real-time account WebSocket channel (`/v1/sync/ws`) owned by the account's `AccountHub`
//! Durable Object.
//!
//! Responsibilities:
//! - Tracks the active signed-in account from [`CloudSession::subscribe`] without tearing down
//!   the WebSocket on non-account metadata changes (such as `plan` updates).
//! - Maintains JSON `{"type":"ping"}` / `{"type":"pong"}` heartbeats and actively tears down
//!   stalled or half-open sockets.
//! - Reconnects with capped exponential backoff + jitter (honoring HTTP 429 `Retry-After`).
//! - Dispatches `seq`, `device`, `presence`, and `plan` events over a broadcast channel.
//! - Triggers [`CloudSession::force_refresh_access_token`] whenever a `{"type":"plan"}` event
//!   arrives or the server closes the socket with an auth/revocation close code.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::time::now_epoch_millis;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, broadcast, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::account::session::{CloudSession, CloudSessionState};
use crate::account::sync_api::CloudSyncApi;
use crate::account::sync_models::{CloudWebSocketCloseInfo, CloudWebSocketSession};
use crate::account::types::{CloudPlan, CloudResult};
use crate::concurrency::lock;

const WS_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const WS_CLOSE_NORMAL: u16 = 1000;
const WS_CLOSE_GOING_AWAY: u16 = 1001;
const WS_CLOSE_POLICY_VIOLATION: u16 = 1008;
const WS_CLOSE_DEVICE_REVOKED: u16 = 4001;
const WS_CLOSE_UNAUTHORIZED: u16 = 4401;
const EVENT_CHANNEL_CAPACITY: usize = 128;

pub const PING_FRAME: &str = r#"{"type":"ping"}"#;
pub const PONG_FRAME: &str = r#"{"type":"pong"}"#;

/// Connection state of the real-time `/v1/sync/ws` channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CloudLinkState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
}

/// Device lifecycle event subtypes delivered on `/v1/sync/ws` `{"type":"device", ...}` frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudDeviceEventKind {
    Added,
    Revoked,
    Renamed,
    Online,
    Offline,
    Unknown,
}

impl CloudDeviceEventKind {
    pub fn from_wire_name(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("added") => Self::Added,
            Some("revoked") => Self::Revoked,
            Some("renamed") => Self::Renamed,
            Some("online") => Self::Online,
            Some("offline") => Self::Offline,
            _ => Self::Unknown,
        }
    }
}

/// Domain events received from `AccountHub` over `/v1/sync/ws`. Every event carries `account_id`
/// so consumers can ignore stale events across account switches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudLinkEvent {
    Seq {
        account_id: String,
        seq: i64,
    },
    Device {
        account_id: String,
        event: CloudDeviceEventKind,
        device_id: String,
        app_instance_id: Option<String>,
        name: Option<String>,
        platform: Option<String>,
        online: Option<bool>,
        last_seen_at: Option<i64>,
    },
    PresenceSnapshot {
        account_id: String,
        online_device_ids: HashSet<String>,
        online_app_instance_ids: HashSet<String>,
    },
    PresenceDelta {
        account_id: String,
        device_id: Option<String>,
        app_instance_id: Option<String>,
        online: bool,
        last_seen_at: Option<i64>,
    },
    PlanChanged {
        account_id: String,
        plan: CloudPlan,
        raw_plan: Option<String>,
    },
}

impl CloudLinkEvent {
    pub fn account_id(&self) -> &str {
        match self {
            Self::Seq { account_id, .. }
            | Self::Device { account_id, .. }
            | Self::PresenceSnapshot { account_id, .. }
            | Self::PresenceDelta { account_id, .. }
            | Self::PlanChanged { account_id, .. } => account_id,
        }
    }
}

/// Timing and reconnect backoff parameters for [`CloudLink`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudLinkConfig {
    pub ping_interval_ms: u64,
    pub pong_timeout_ms: u64,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub backoff_multiplier: f64,
    pub jitter_fraction: f64,
    pub min_stable_connection_ms: i64,
    pub max_retry_after_ms: u64,
}

impl Default for CloudLinkConfig {
    fn default() -> Self {
        Self {
            ping_interval_ms: 30_000,
            pong_timeout_ms: 10_000,
            initial_backoff_ms: 1_000,
            max_backoff_ms: 60_000,
            backoff_multiplier: 2.0,
            jitter_fraction: 0.2,
            min_stable_connection_ms: 5_000,
            max_retry_after_ms: 300_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedCloudLinkFrame {
    Ping,
    Pong,
    Event(CloudLinkEvent),
    Ignored(&'static str),
}

/// Parses one JSON text frame emitted by `AccountHub` on `/v1/sync/ws`.
pub(crate) fn parse_server_frame(account_id: &str, raw_text: &str) -> ParsedCloudLinkFrame {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(raw_text) else {
        return ParsedCloudLinkFrame::Ignored("malformed_json");
    };
    let Some(frame_type) = json_str(&root, "type").map(str::to_ascii_lowercase) else {
        return ParsedCloudLinkFrame::Ignored("missing_type");
    };

    match frame_type.as_str() {
        "pong" => ParsedCloudLinkFrame::Pong,
        "ping" => ParsedCloudLinkFrame::Ping,
        "seq" => {
            let Some(seq) = json_i64(&root, "seq") else {
                return ParsedCloudLinkFrame::Ignored("missing_seq");
            };
            if seq < 0 {
                return ParsedCloudLinkFrame::Ignored("negative_seq");
            }
            ParsedCloudLinkFrame::Event(CloudLinkEvent::Seq {
                account_id: account_id.to_owned(),
                seq,
            })
        }
        "plan" => {
            let raw_plan = json_str(&root, "plan").map(str::to_owned);
            let plan = raw_plan
                .as_deref()
                .map(CloudPlan::from_wire_name)
                .unwrap_or(CloudPlan::None);
            ParsedCloudLinkFrame::Event(CloudLinkEvent::PlanChanged {
                account_id: account_id.to_owned(),
                plan,
                raw_plan,
            })
        }
        "device" => parse_device_frame(account_id, &root),
        "presence" => parse_presence_frame(account_id, &root),
        _ => ParsedCloudLinkFrame::Ignored("unknown_type"),
    }
}

fn parse_device_frame(
    account_id: &str,
    root: &serde_json::Map<String, Value>,
) -> ParsedCloudLinkFrame {
    let Some(device_id) = json_non_blank_str(root, "deviceId") else {
        return ParsedCloudLinkFrame::Ignored("missing_device_id");
    };
    let event = CloudDeviceEventKind::from_wire_name(json_str(root, "event"));
    ParsedCloudLinkFrame::Event(CloudLinkEvent::Device {
        account_id: account_id.to_owned(),
        event,
        device_id,
        app_instance_id: json_non_blank_str(root, "appInstanceId"),
        name: json_non_blank_str(root, "name"),
        platform: json_non_blank_str(root, "platform"),
        online: json_bool(root, "online"),
        last_seen_at: json_i64(root, "lastSeenAt"),
    })
}

fn parse_presence_frame(
    account_id: &str,
    root: &serde_json::Map<String, Value>,
) -> ParsedCloudLinkFrame {
    let online_flag = json_bool(root, "online");
    let single_device_id = json_non_blank_str(root, "deviceId");
    let single_app_id = json_non_blank_str(root, "appInstanceId");
    if let Some(online) = online_flag
        && (single_device_id.is_some() || single_app_id.is_some())
    {
        return ParsedCloudLinkFrame::Event(CloudLinkEvent::PresenceDelta {
            account_id: account_id.to_owned(),
            device_id: single_device_id,
            app_instance_id: single_app_id,
            online,
            last_seen_at: json_i64(root, "lastSeenAt"),
        });
    }

    let mut online_device_ids = HashSet::new();
    let mut online_app_instance_ids = HashSet::new();
    let mut has_snapshot_key = false;

    if let Some(Value::Array(arr)) = root.get("onlineDeviceIds") {
        has_snapshot_key = true;
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                online_device_ids.insert(s.to_owned());
            }
        }
    }
    if let Some(Value::Array(arr)) = root.get("onlineAppInstanceIds") {
        has_snapshot_key = true;
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                online_app_instance_ids.insert(s.to_owned());
            }
        }
    }
    if let Some(Value::Array(arr)) = root.get("devices") {
        has_snapshot_key = true;
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if json_bool(obj, "online") == Some(false) {
                continue;
            }
            if let Some(dev_id) = json_non_blank_str(obj, "deviceId") {
                online_device_ids.insert(dev_id);
            }
            if let Some(app_id) = json_non_blank_str(obj, "appInstanceId") {
                online_app_instance_ids.insert(app_id);
            }
        }
    }

    if has_snapshot_key {
        ParsedCloudLinkFrame::Event(CloudLinkEvent::PresenceSnapshot {
            account_id: account_id.to_owned(),
            online_device_ids,
            online_app_instance_ids,
        })
    } else {
        ParsedCloudLinkFrame::Ignored("invalid_presence")
    }
}

fn json_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)?.as_str()
}

fn json_non_blank_str(map: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    json_str(map, key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn json_i64(map: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    map.get(key)?.as_i64()
}

fn json_bool(map: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key)?.as_bool()
}

struct LifecycleHandles {
    runner: Option<JoinHandle<()>>,
    plan_refresh: Option<JoinHandle<()>>,
    active_session: Option<Arc<dyn CloudWebSocketSession>>,
}

pub type JitterFn = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Real-time WebSocket link to `AccountHub` (`/v1/sync/ws`).
pub struct CloudLink {
    cloud_session: Arc<CloudSession>,
    sync_api: Arc<dyn CloudSyncApi>,
    config: CloudLinkConfig,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    jitter_fn: JitterFn,
    lifecycle: Mutex<LifecycleHandles>,
    state_tx: watch::Sender<CloudLinkState>,
    connected_account_tx: watch::Sender<Option<String>>,
    reconnect_tx: watch::Sender<u64>,
    events_tx: broadcast::Sender<CloudLinkEvent>,
}

impl CloudLink {
    pub fn new(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        config: CloudLinkConfig,
    ) -> Arc<Self> {
        Self::with_hooks(
            cloud_session,
            sync_api,
            config,
            Arc::new(now_epoch_millis),
            Arc::new(default_jitter_ratio),
        )
    }

    pub fn with_hooks(
        cloud_session: Arc<CloudSession>,
        sync_api: Arc<dyn CloudSyncApi>,
        config: CloudLinkConfig,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
        jitter_fn: JitterFn,
    ) -> Arc<Self> {
        let (state_tx, _) = watch::channel(CloudLinkState::Disconnected);
        let (connected_account_tx, _) = watch::channel(None);
        let (reconnect_tx, _) = watch::channel(0u64);
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Arc::new(Self {
            cloud_session,
            sync_api,
            config,
            clock_ms,
            jitter_fn,
            lifecycle: Mutex::new(LifecycleHandles {
                runner: None,
                plan_refresh: None,
                active_session: None,
            }),
            state_tx,
            connected_account_tx,
            reconnect_tx,
            events_tx,
        })
    }

    pub fn current_state(&self) -> CloudLinkState {
        *self.state_tx.borrow()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<CloudLinkState> {
        self.state_tx.subscribe()
    }

    pub fn connected_account_id(&self) -> Option<String> {
        self.connected_account_tx.borrow().clone()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<CloudLinkEvent> {
        self.events_tx.subscribe()
    }

    /// Starts observing [`CloudSession`] and maintaining `/v1/sync/ws` while signed in. Idempotent.
    pub fn start(self: &Arc<Self>) {
        let mut handles = lock(&self.lifecycle);
        if handles.runner.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        handles.runner = Some(tokio::spawn(async move {
            this.run_session_observer().await;
        }));
    }

    /// Gracefully stops the WebSocket loop and closes any open socket. Idempotent.
    pub async fn stop(&self) {
        let (runner, plan_refresh, active_session) = {
            let mut handles = lock(&self.lifecycle);
            (
                handles.runner.take(),
                handles.plan_refresh.take(),
                handles.active_session.take(),
            )
        };
        if let Some(session) = active_session {
            session.close(WS_CLOSE_NORMAL, "client_closing").await;
        }
        if let Some(handle) = runner {
            handle.abort();
            let _ = handle.await;
        }
        if let Some(handle) = plan_refresh {
            handle.abort();
            let _ = handle.await;
        }
        self.state_tx.send_replace(CloudLinkState::Disconnected);
        self.connected_account_tx.send_replace(None);
    }

    /// Wakes the reconnect backoff immediately (e.g. after network change or wake from sleep).
    pub fn reconnect_now(&self) {
        self.reconnect_tx.send_modify(|seq| {
            *seq = seq.wrapping_add(1);
        });
    }

    pub(crate) fn compute_backoff_delay_ms(
        &self,
        attempt: u32,
        retry_after_seconds: Option<u32>,
    ) -> u64 {
        let normalized_attempt = attempt.max(1);
        let initial = self.config.initial_backoff_ms.max(1);
        let max_delay = self.config.max_backoff_ms.max(initial);
        let multiplier = self.config.backoff_multiplier.max(1.0);

        let mut base = initial as f64;
        for _ in 1..normalized_attempt {
            if base >= max_delay as f64 {
                break;
            }
            base = (base * multiplier).min(max_delay as f64);
        }
        let capped_base = (base.round() as u64).clamp(initial, max_delay);
        let jitter_fraction = self.config.jitter_fraction.clamp(0.0, 1.0);
        let jitter_ratio = (self.jitter_fn)().clamp(-1.0, 1.0) * jitter_fraction;
        let jittered = ((capped_base as f64) * (1.0 + jitter_ratio))
            .round()
            .clamp(0.0, max_delay as f64) as u64;

        match retry_after_seconds.filter(|&s| s > 0) {
            Some(secs) => {
                let retry_ms = (u64::from(secs) * 1_000).min(self.config.max_retry_after_ms);
                jittered.max(retry_ms)
            }
            None => jittered,
        }
    }

    async fn run_session_observer(self: Arc<Self>) {
        struct AbortOnDrop(JoinHandle<()>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }

        let mut session_rx = self.cloud_session.subscribe();
        let mut active_account_id: Option<String> = None;
        let mut account_task: Option<AbortOnDrop> = None;

        loop {
            let next_account_id = match &session_rx.borrow_and_update().state {
                CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
                CloudSessionState::SignedOut => None,
            };

            if next_account_id != active_account_id {
                if let Some(prev) = account_task.take() {
                    let active_session = { lock(&self.lifecycle).active_session.take() };
                    if let Some(session) = active_session {
                        session.close(WS_CLOSE_NORMAL, "account_changed").await;
                    }
                    drop(prev);
                }
                self.state_tx.send_replace(CloudLinkState::Disconnected);
                self.connected_account_tx.send_replace(None);
                active_account_id = next_account_id.clone();

                if let Some(account_id) = next_account_id {
                    let this = Arc::clone(&self);
                    account_task = Some(AbortOnDrop(tokio::spawn(async move {
                        this.run_account_connection_loop(account_id).await;
                    })));
                }
            }

            if session_rx.changed().await.is_err() {
                break;
            }
        }

        if let Some(task) = account_task.take() {
            let active_session = { lock(&self.lifecycle).active_session.take() };
            if let Some(session) = active_session {
                session.close(WS_CLOSE_NORMAL, "client_closing").await;
            }
            drop(task);
        }
        self.state_tx.send_replace(CloudLinkState::Disconnected);
        self.connected_account_tx.send_replace(None);
    }

    async fn run_account_connection_loop(self: Arc<Self>, account_id: String) {
        let mut backoff_attempt: u32 = 0;
        let mut reconnect_rx = self.reconnect_tx.subscribe();

        loop {
            // Drain any stale manual reconnect trigger before starting this attempt.
            let _ = reconnect_rx.borrow_and_update();
            if !self.is_still_signed_in_as(&account_id) {
                break;
            }

            self.state_tx.send_replace(CloudLinkState::Connecting);
            self.connected_account_tx.send_replace(None);

            let open_outcome = self.sync_api.open_sync_websocket().await;
            let mut retry_after = None;
            match open_outcome {
                CloudResult::Ok(session) => {
                    let connected_at_ms = (self.clock_ms)();
                    lock(&self.lifecycle).active_session = Some(Arc::clone(&session));
                    self.connected_account_tx
                        .send_replace(Some(account_id.clone()));
                    self.state_tx.send_replace(CloudLinkState::Connected);
                    info!(account = %account_id, "CloudLink connected");

                    let session_result = self
                        .run_connected_session(&account_id, Arc::clone(&session))
                        .await;
                    let close_info = if session_result.closed_by_heartbeat {
                        None
                    } else {
                        session.close_info().await
                    };
                    let _ = tokio::time::timeout(
                        WS_CLOSE_TIMEOUT,
                        session.close(WS_CLOSE_NORMAL, "client_closing"),
                    )
                    .await;
                    {
                        let mut handles = lock(&self.lifecycle);
                        if handles
                            .active_session
                            .as_ref()
                            .is_some_and(|s| Arc::ptr_eq(s, &session))
                        {
                            handles.active_session = None;
                        }
                    }

                    self.state_tx.send_replace(CloudLinkState::Disconnected);
                    self.connected_account_tx.send_replace(None);

                    let elapsed_ms = (self.clock_ms)().saturating_sub(connected_at_ms);
                    let was_healthy = elapsed_ms >= self.config.min_stable_connection_ms
                        && (!session_result.timed_out || session_result.received_server_activity);
                    if was_healthy {
                        backoff_attempt = 0;
                    }

                    debug!(
                        account = %account_id,
                        code = ?close_info.as_ref().and_then(|c| c.code),
                        reason = ?close_info.as_ref().map(|c| c.message.as_str()),
                        "CloudLink session closed"
                    );
                    if is_auth_revocation_close(close_info.as_ref()) {
                        let refresh = self.cloud_session.force_refresh_access_token().await;
                        if let CloudResult::SignedOut { code } = refresh {
                            warn!(
                                account = %account_id,
                                %code,
                                "CloudLink confirmed device revocation after WS close"
                            );
                            break;
                        }
                    }
                }
                CloudResult::SignedOut { code } => {
                    self.state_tx.send_replace(CloudLinkState::Disconnected);
                    self.connected_account_tx.send_replace(None);
                    warn!(account = %account_id, %code, "CloudLink stopping: signed out");
                    break;
                }
                CloudResult::ClockSkew { .. } => {
                    self.state_tx.send_replace(CloudLinkState::Disconnected);
                    self.connected_account_tx.send_replace(None);
                    warn!(account = %account_id, "CloudLink clock skew during connect");
                }
                CloudResult::Failed(failure) => {
                    self.state_tx.send_replace(CloudLinkState::Disconnected);
                    self.connected_account_tx.send_replace(None);
                    retry_after = failure.retry_after_seconds;
                    warn!(
                        account = %account_id,
                        status = ?failure.status,
                        code = ?failure.code,
                        msg = ?failure.message,
                        "CloudLink connect failed"
                    );
                }
            }

            if !self.is_still_signed_in_as(&account_id) {
                break;
            }

            backoff_attempt = backoff_attempt.saturating_add(1);
            let wait_ms = self.compute_backoff_delay_ms(backoff_attempt, retry_after);
            debug!(
                account = %account_id,
                attempt = backoff_attempt,
                wait_ms,
                "CloudLink scheduling reconnect"
            );
            let woken_early = await_backoff_or_reconnect(wait_ms, &mut reconnect_rx).await;
            if woken_early {
                backoff_attempt = 0;
            }
        }

        self.state_tx.send_replace(CloudLinkState::Disconnected);
        self.connected_account_tx.send_replace(None);
    }

    async fn run_connected_session(
        self: &Arc<Self>,
        account_id: &str,
        session: Arc<dyn CloudWebSocketSession>,
    ) -> ConnectedSessionResult {
        let pending_pong: Arc<AsyncMutex<Option<oneshot::Sender<()>>>> =
            Arc::new(AsyncMutex::new(None));
        let received_activity = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let closed_by_heartbeat = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let recv_this = Arc::clone(self);
        let recv_account = account_id.to_owned();
        let recv_session = Arc::clone(&session);
        let recv_pong = Arc::clone(&pending_pong);
        let recv_activity = Arc::clone(&received_activity);

        let receive_handle = tokio::spawn(async move {
            while let Some(text) = recv_session.receive_text().await {
                match parse_server_frame(&recv_account, &text) {
                    ParsedCloudLinkFrame::Pong => {
                        recv_activity.store(true, std::sync::atomic::Ordering::Release);
                        if let Some(tx) = recv_pong.lock().await.take() {
                            let _ = tx.send(());
                        }
                    }
                    ParsedCloudLinkFrame::Ping => {
                        recv_activity.store(true, std::sync::atomic::Ordering::Release);
                        let _ = recv_session.send_text(PONG_FRAME).await;
                    }
                    ParsedCloudLinkFrame::Event(event) => {
                        recv_activity.store(true, std::sync::atomic::Ordering::Release);
                        if let CloudLinkEvent::PlanChanged {
                            ref account_id,
                            plan,
                            ref raw_plan,
                        } = event
                        {
                            recv_this.schedule_plan_refresh(
                                account_id.clone(),
                                plan,
                                raw_plan.clone(),
                            );
                        }
                        let _ = recv_this.events_tx.send(event);
                    }
                    ParsedCloudLinkFrame::Ignored(reason) => {
                        debug!(reason, "CloudLink ignored frame");
                    }
                }
            }
        });

        let heartbeat_handle = if self.config.ping_interval_ms > 0 {
            let hb_session = Arc::clone(&session);
            let hb_pong = Arc::clone(&pending_pong);
            let hb_timed_out = Arc::clone(&timed_out);
            let hb_closed = Arc::clone(&closed_by_heartbeat);
            let ping_interval = Duration::from_millis(self.config.ping_interval_ms);
            let pong_timeout = Duration::from_millis(self.config.pong_timeout_ms.max(1));
            Some(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(ping_interval).await;
                    let (tx, rx) = oneshot::channel();
                    *hb_pong.lock().await = Some(tx);
                    if let Err(err) = hb_session.send_text(PING_FRAME).await {
                        hb_closed.store(true, std::sync::atomic::Ordering::Release);
                        warn!(error = %err, "CloudLink failed to send ping; reconnecting");
                        let _ = tokio::time::timeout(
                            WS_CLOSE_TIMEOUT,
                            hb_session.close(WS_CLOSE_GOING_AWAY, "ping_send_failed"),
                        )
                        .await;
                        break;
                    }
                    let got_pong = tokio::time::timeout(pong_timeout, rx).await.is_ok();
                    if !got_pong {
                        hb_timed_out.store(true, std::sync::atomic::Ordering::Release);
                        hb_closed.store(true, std::sync::atomic::Ordering::Release);
                        warn!(
                            timeout_ms = pong_timeout.as_millis() as u64,
                            "CloudLink heartbeat pong timed out; tearing down socket"
                        );
                        let _ = tokio::time::timeout(
                            WS_CLOSE_TIMEOUT,
                            hb_session.close(WS_CLOSE_GOING_AWAY, "heartbeat_timeout"),
                        )
                        .await;
                        break;
                    }
                }
            }))
        } else {
            None
        };

        let _ = receive_handle.await;
        if let Some(hb) = heartbeat_handle {
            hb.abort();
            let _ = hb.await;
        }

        ConnectedSessionResult {
            timed_out: timed_out.load(std::sync::atomic::Ordering::Acquire),
            closed_by_heartbeat: closed_by_heartbeat.load(std::sync::atomic::Ordering::Acquire),
            received_server_activity: received_activity.load(std::sync::atomic::Ordering::Acquire),
        }
    }

    fn schedule_plan_refresh(
        self: &Arc<Self>,
        account_id: String,
        plan: CloudPlan,
        raw_plan: Option<String>,
    ) {
        let mut handles = lock(&self.lifecycle);
        if handles.runner.as_ref().is_none_or(|h| h.is_finished()) {
            return;
        }
        let previous = handles.plan_refresh.take();
        let this = Arc::clone(self);
        handles.plan_refresh = Some(tokio::spawn(async move {
            if let Some(prev) = previous {
                let _ = prev.await;
            }
            if !this.is_still_signed_in_as(&account_id) {
                return;
            }
            info!(
                plan = raw_plan.as_deref().unwrap_or(plan.wire_name()),
                "CloudLink received plan event; refreshing access token"
            );
            if let CloudResult::Failed(failure) =
                this.cloud_session.force_refresh_access_token().await
            {
                warn!(
                    status = ?failure.status,
                    code = ?failure.code,
                    "CloudLink force_refresh_access_token after plan event failed"
                );
            }
        }));
    }

    fn is_still_signed_in_as(&self, account_id: &str) -> bool {
        self.cloud_session.current_account_id().as_deref() == Some(account_id)
    }
}

struct ConnectedSessionResult {
    timed_out: bool,
    closed_by_heartbeat: bool,
    received_server_activity: bool,
}

async fn await_backoff_or_reconnect(wait_ms: u64, reconnect_rx: &mut watch::Receiver<u64>) -> bool {
    if wait_ms == 0 {
        return false;
    }
    tokio::select! {
        biased;
        changed = reconnect_rx.changed() => {
            if changed.is_ok() {
                let _ = reconnect_rx.borrow_and_update();
                true
            } else {
                false
            }
        }
        () = tokio::time::sleep(Duration::from_millis(wait_ms)) => false,
    }
}

fn is_auth_revocation_close(close_info: Option<&CloudWebSocketCloseInfo>) -> bool {
    let Some(info) = close_info else {
        return false;
    };
    if matches!(
        info.code,
        Some(WS_CLOSE_POLICY_VIOLATION | WS_CLOSE_DEVICE_REVOKED | WS_CLOSE_UNAUTHORIZED)
    ) {
        return true;
    }
    let lower = info.message.to_ascii_lowercase();
    lower.contains("revoked") || lower.contains("unauthorized")
}

fn default_jitter_ratio() -> f64 {
    let bits = uuid::Uuid::new_v4().as_u128() as u64;
    let unit = (bits as f64) / (u64::MAX as f64);
    unit * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use std::collections::{HashSet, VecDeque};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crosspaste_crypto::SecureKeyPair;
    use tokio::sync::mpsc;

    use super::*;
    use crate::account::client::{BoxFuture, CloudAccountClient};
    use crate::account::content_key::{CloudContentKey, InMemoryCloudContentKeyStore};
    use crate::account::device_key::CloudDeviceKey;
    use crate::account::session::CloudSessionStore;
    use crate::account::sync_models::{
        CloudItem, CloudItemCompleteResponse, CloudItemDownloadsResponse, CloudItemPage,
        CloudItemUpsertRequest, CloudItemUpsertResponse, CloudManifestPatchRequest,
        CloudManifestPatchResponse,
    };
    use crate::account::types::{
        AccessToken, AuthSessionResponse, CloudAccount, CloudDeviceList, CloudFailure, CloudQuota,
        ContentKeyResponse, DeviceTokenRequest, EmailCodeStartRequest, EmailCodeStartResponse,
        EmailCodeVerifyRequest, PluginAssertionRequest, PluginAssertionResponse, SignInProvider,
        StoredCloudSession,
    };
    use crate::app_info_factory::create_app_info;

    struct FakeSessionStore(Mutex<Option<StoredCloudSession>>);
    impl CloudSessionStore for FakeSessionStore {
        fn load(&self) -> Option<StoredCloudSession> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, session: StoredCloudSession) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(session);
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct FakeAccountClient {
        device_token_calls: AtomicUsize,
        revoke_on_refresh: AtomicBool,
    }

    impl FakeAccountClient {
        fn new(revoke_on_refresh: bool) -> Arc<Self> {
            Arc::new(Self {
                device_token_calls: AtomicUsize::new(0),
                revoke_on_refresh: AtomicBool::new(revoke_on_refresh),
            })
        }
    }

    impl CloudAccountClient for FakeAccountClient {
        fn start_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeStartRequest,
        ) -> BoxFuture<'a, CloudResult<EmailCodeStartResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn verify_email_code<'a>(
            &'a self,
            _req: &'a EmailCodeVerifyRequest,
        ) -> BoxFuture<'a, CloudResult<AuthSessionResponse>> {
            Box::pin(async {
                CloudResult::Ok(AuthSessionResponse {
                    account_id: "acc-1".into(),
                    device_id: "dev-1".into(),
                    is_new_account: false,
                    token: AccessToken {
                        access_token: "jwt-initial".into(),
                        expires_in: 3600,
                        plan: CloudPlan::CloudMonthly,
                        quota: CloudQuota::default(),
                    },
                })
            })
        }
        fn device_token<'a>(
            &'a self,
            _req: &'a DeviceTokenRequest,
        ) -> BoxFuture<'a, CloudResult<AccessToken>> {
            self.device_token_calls.fetch_add(1, Ordering::SeqCst);
            let revoked = self.revoke_on_refresh.load(Ordering::Acquire);
            Box::pin(async move {
                if revoked {
                    CloudResult::SignedOut {
                        code: "device_revoked".into(),
                    }
                } else {
                    CloudResult::Ok(AccessToken {
                        access_token: "jwt-refreshed".into(),
                        expires_in: 3600,
                        plan: CloudPlan::CloudMonthly,
                        quota: CloudQuota::default(),
                    })
                }
            })
        }
        fn get_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<CloudAccount>> {
            Box::pin(async {
                CloudResult::Ok(CloudAccount {
                    account_id: "acc-1".into(),
                    plan: CloudPlan::CloudMonthly,
                    entitlement_ends_at: None,
                    entitlements: Vec::new(),
                    quota: CloudQuota::default(),
                    used_bytes: 0,
                    identities: Vec::new(),
                    created_at: 0,
                    can_delete_account: true,
                })
            })
        }
        fn get_content_key<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<ContentKeyResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_devices<'a>(
            &'a self,
            _token: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudDeviceList>> {
            Box::pin(async {
                CloudResult::Ok(CloudDeviceList {
                    devices: Vec::new(),
                    can_manage_devices: true,
                    max_devices: 5,
                })
            })
        }
        fn remove_device<'a>(
            &'a self,
            _token: &'a str,
            _device_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn delete_account<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn issue_plugin_assertion<'a>(
            &'a self,
            _token: &'a str,
            _req: &'a PluginAssertionRequest,
        ) -> BoxFuture<'a, CloudResult<PluginAssertionResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
    }

    struct FakeWsSession {
        incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<Option<String>>>,
        sent: Mutex<Vec<String>>,
        closed: AtomicBool,
        close_tx: watch::Sender<bool>,
        close_info: Option<CloudWebSocketCloseInfo>,
    }

    impl FakeWsSession {
        fn new(
            close_info: Option<CloudWebSocketCloseInfo>,
        ) -> (Arc<Self>, mpsc::UnboundedSender<Option<String>>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let (close_tx, _) = watch::channel(false);
            (
                Arc::new(Self {
                    incoming: tokio::sync::Mutex::new(rx),
                    sent: Mutex::new(Vec::new()),
                    closed: AtomicBool::new(false),
                    close_tx,
                    close_info,
                }),
                tx,
            )
        }
    }

    impl CloudWebSocketSession for FakeWsSession {
        fn receive_text(&self) -> BoxFuture<'_, Option<String>> {
            Box::pin(async move {
                let mut rx = self.incoming.lock().await;
                let mut close_rx = self.close_tx.subscribe();
                if *close_rx.borrow() {
                    return None;
                }
                tokio::select! {
                    biased;
                    _ = close_rx.wait_for(|&c| c) => None,
                    frame = rx.recv() => frame.flatten(),
                }
            })
        }
        fn send_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
            self.sent.lock().unwrap().push(text.to_owned());
            Box::pin(async { Ok(()) })
        }
        fn close<'a>(&'a self, _code: u16, _message: &'a str) -> BoxFuture<'a, ()> {
            self.closed.store(true, Ordering::Release);
            let _ = self.close_tx.send(true);
            Box::pin(async {})
        }
        fn close_info(&self) -> BoxFuture<'_, Option<CloudWebSocketCloseInfo>> {
            let info = self.close_info.clone();
            Box::pin(async move { info })
        }
    }

    struct FakeWsSyncApi {
        sessions: Mutex<VecDeque<CloudResult<Arc<dyn CloudWebSocketSession>>>>,
        open_calls: AtomicUsize,
    }

    impl FakeWsSyncApi {
        fn new(sessions: Vec<CloudResult<Arc<dyn CloudWebSocketSession>>>) -> Arc<Self> {
            Arc::new(Self {
                sessions: Mutex::new(sessions.into()),
                open_calls: AtomicUsize::new(0),
            })
        }
    }

    impl CloudSyncApi for FakeWsSyncApi {
        fn base_url(&self) -> &str {
            "http://mock"
        }
        fn get_content_key(&self) -> BoxFuture<'_, CloudResult<CloudContentKey>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn list_items(
            &self,
            _after: i64,
            _limit: usize,
        ) -> BoxFuture<'_, CloudResult<CloudItemPage>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<CloudItem>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn put_item<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudItemUpsertRequest,
        ) -> BoxFuture<'a, CloudResult<CloudItemUpsertResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn patch_item_manifest<'a>(
            &'a self,
            _item_id: &'a str,
            _request: &'a CloudManifestPatchRequest,
        ) -> BoxFuture<'a, CloudResult<CloudManifestPatchResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn complete_item<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemCompleteResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn get_item_downloads<'a>(
            &'a self,
            _item_id: &'a str,
        ) -> BoxFuture<'a, CloudResult<CloudItemDownloadsResponse>> {
            Box::pin(async { CloudResult::Failed(CloudFailure::network("unused")) })
        }
        fn delete_item<'a>(&'a self, _item_id: &'a str) -> BoxFuture<'a, CloudResult<()>> {
            Box::pin(async { CloudResult::Ok(()) })
        }
        fn open_sync_websocket(
            &self,
        ) -> BoxFuture<'_, CloudResult<Arc<dyn CloudWebSocketSession>>> {
            self.open_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                self.sessions
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| CloudResult::Failed(CloudFailure::network("exhausted")))
            })
        }
    }

    async fn signed_in_session(client: Arc<FakeAccountClient>) -> Arc<CloudSession> {
        let key_pair = Arc::new(SecureKeyPair::generate());
        let device_key = CloudDeviceKey::new(key_pair);
        let fp = device_key.fingerprint();
        let store = Arc::new(FakeSessionStore(Mutex::new(Some(StoredCloudSession {
            account_id: "acc-1".into(),
            device_id: "dev-1".into(),
            key_fingerprint: fp,
            provider: SignInProvider::Email,
            email: Some("a@example.com".into()),
            entitlements: Vec::new(),
            entitlements_known: true,
            last_checked_at: 1_700_000_000_000,
        }))));
        let session = CloudSession::new(
            create_app_info("app-local".into()),
            client,
            device_key,
            store,
            Arc::new(InMemoryCloudContentKeyStore::default()),
        );
        let _ = session
            .verify_email_code("a@example.com", "ch-1", "123456")
            .await;
        session
    }

    #[test]
    fn parse_server_frame_handles_all_account_hub_frame_types() {
        assert_eq!(
            parse_server_frame("a", r#"{"type":"pong"}"#),
            ParsedCloudLinkFrame::Pong
        );
        assert_eq!(
            parse_server_frame("a", r#"{"type":"ping"}"#),
            ParsedCloudLinkFrame::Ping
        );
        assert_eq!(
            parse_server_frame("a", r#"{"type":"seq","seq":42}"#),
            ParsedCloudLinkFrame::Event(CloudLinkEvent::Seq {
                account_id: "a".into(),
                seq: 42
            })
        );
        assert_eq!(
            parse_server_frame("a", r#"{"type":"plan","plan":"cloud_monthly"}"#),
            ParsedCloudLinkFrame::Event(CloudLinkEvent::PlanChanged {
                account_id: "a".into(),
                plan: CloudPlan::CloudMonthly,
                raw_plan: Some("cloud_monthly".into()),
            })
        );
        assert_eq!(
            parse_server_frame(
                "a",
                r#"{"type":"presence","onlineDeviceIds":["d1"],"onlineAppInstanceIds":["app-1"]}"#
            ),
            ParsedCloudLinkFrame::Event(CloudLinkEvent::PresenceSnapshot {
                account_id: "a".into(),
                online_device_ids: HashSet::from(["d1".into()]),
                online_app_instance_ids: HashSet::from(["app-1".into()]),
            })
        );
        assert_eq!(
            parse_server_frame(
                "a",
                r#"{"type":"presence","deviceId":"d2","appInstanceId":"app-2","online":true,"lastSeenAt":123}"#
            ),
            ParsedCloudLinkFrame::Event(CloudLinkEvent::PresenceDelta {
                account_id: "a".into(),
                device_id: Some("d2".into()),
                app_instance_id: Some("app-2".into()),
                online: true,
                last_seen_at: Some(123),
            })
        );
        assert!(matches!(
            parse_server_frame("a", "not-json"),
            ParsedCloudLinkFrame::Ignored("malformed_json")
        ));
    }

    #[tokio::test]
    async fn cloud_link_tears_down_half_open_socket_on_pong_timeout_and_handles_plan_and_revocation()
     {
        // 1. Half-open socket (no pong response) closes via heartbeat timeout and triggers reconnect,
        //    and receiving `plan` forces CloudSession::force_refresh_access_token.
        let account_client = FakeAccountClient::new(false);
        let session = signed_in_session(account_client.clone()).await;
        let (ws1, tx1) = FakeWsSession::new(None);
        let (ws2, _tx2) = FakeWsSession::new(None);
        let sync_api = FakeWsSyncApi::new(vec![
            CloudResult::Ok(ws1.clone()),
            CloudResult::Ok(ws2.clone()),
        ]);
        let link = CloudLink::new(
            session,
            sync_api.clone(),
            CloudLinkConfig {
                ping_interval_ms: 40,
                pong_timeout_ms: 40,
                initial_backoff_ms: 20,
                max_backoff_ms: 40,
                jitter_fraction: 0.0,
                ..CloudLinkConfig::default()
            },
        );
        let mut events = link.subscribe_events();
        link.start();

        // Send a `plan` frame on ws1, then withhold `pong` to force heartbeat timeout & reconnect.
        tx1.send(Some(r#"{"type":"plan","plan":"cloud_monthly"}"#.into()))
            .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ev,
            CloudLinkEvent::PlanChanged {
                plan: CloudPlan::CloudMonthly,
                ..
            }
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            while account_client.device_token_calls.load(Ordering::SeqCst) == 0
                || sync_api.open_calls.load(Ordering::SeqCst) < 2
            {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("plan event should force refresh and heartbeat timeout should reconnect");
        assert!(ws1.closed.load(Ordering::Acquire));
        assert!(
            ws1.sent
                .lock()
                .unwrap()
                .iter()
                .any(|s| s == r#"{"type":"ping"}"#)
        );
        link.stop().await;

        // 2. Server close code 4001 (device revoked) triggers forced refresh and stops loop when SignedOut.
        let revoked_client = FakeAccountClient::new(true);
        let revoked_session = signed_in_session(revoked_client.clone()).await;
        let (ws_revoked, tx_revoked) = FakeWsSession::new(Some(CloudWebSocketCloseInfo {
            code: Some(WS_CLOSE_DEVICE_REVOKED),
            message: "device_revoked".into(),
        }));
        let revoked_api = FakeWsSyncApi::new(vec![CloudResult::Ok(ws_revoked)]);
        let revoked_link = CloudLink::new(
            revoked_session.clone(),
            revoked_api.clone(),
            CloudLinkConfig {
                initial_backoff_ms: 20,
                max_backoff_ms: 40,
                jitter_fraction: 0.0,
                ..CloudLinkConfig::default()
            },
        );
        revoked_link.start();
        let _ = tx_revoked.send(None);
        tokio::time::timeout(Duration::from_secs(2), async {
            while revoked_session.current_account_id().is_some() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("4001 close must force refresh and transition session to SignedOut");
        assert_eq!(revoked_api.open_calls.load(Ordering::SeqCst), 1);
        revoked_link.stop().await;
    }
}
