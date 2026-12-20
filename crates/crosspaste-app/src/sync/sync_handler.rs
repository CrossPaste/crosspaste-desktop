//! Port of Kotlin `GeneralSyncHandler` (with its single-implementation `SyncHandler`
//! interface): one per known device. It watches the device's stored record and asks the
//! resolver to act when the record changes in a way that needs it, and polls on the
//! [`SyncPollingManager`] schedule. Settings, exit, and removal requests go through the
//! resolver as events, like resolves, so they run under the device's lock.
//!
//! The v2 pairing requests come with the v2 fallback.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::sync::{SyncRuntimeInfo, host_info_list_equal, sync_state};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::net::sync_api::VersionRelation;
use crate::sync::sync_event::{ResolveCallback, SyncEvent};
use crate::sync::sync_polling_manager::SyncPollingManager;

/// Kotlin's `emitEvent`: the sync manager's unbounded event channel.
pub type EventSender = mpsc::UnboundedSender<SyncEvent>;

/// How long `get_connect_host_address` waits for a resolve to find an address.
const CONNECT_HOST_TIMEOUT: Duration = Duration::from_secs(5);

/// Pure Sans-I/O actions decided when a device's stored [`SyncRuntimeInfo`] record changes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SyncRecordReaction {
    pub(crate) reset_polling_backoff: bool,
    pub(crate) refresh_mdns: bool,
    pub(crate) trigger_resolve: bool,
}

/// Pure Sans-I/O state-change decision function comparing the previous and current stored
/// [`SyncRuntimeInfo`] snapshots.
pub(crate) fn decide_runtime_info_change(
    previous: &SyncRuntimeInfo,
    current: &SyncRuntimeInfo,
) -> SyncRecordReaction {
    if current.port != previous.port {
        return SyncRecordReaction {
            trigger_resolve: true,
            ..SyncRecordReaction::default()
        };
    }

    // A new connect address only needs a resolve while connected (mDNS advertised a new address
    // for a live peer). In any other state a resolve here would run on every write of a failing
    // pass (CONNECTING at the new address, DISCONNECTED at the old) and loop. The backoff is
    // moved by failed polls only, never by a write, so discovery writes cannot starve polling.
    if current.connect_state == sync_state::CONNECTED
        && previous.connect_host_address.is_some()
        && current.connect_host_address.is_some()
        && previous.connect_host_address != current.connect_host_address
    {
        return SyncRecordReaction {
            trigger_resolve: true,
            ..SyncRecordReaction::default()
        };
    }

    if current.connect_state != previous.connect_state {
        return match current.connect_state {
            // Ask active mDNS to refresh this device when entering non-connected states.
            // Reconnect at once only after a connection dropped; a failed attempt (CONNECTING to
            // DISCONNECTED) is retried by polling, with backoff.
            sync_state::DISCONNECTED => SyncRecordReaction {
                refresh_mdns: true,
                trigger_resolve: previous.connect_state == sync_state::CONNECTED,
                ..SyncRecordReaction::default()
            },
            sync_state::INCOMPATIBLE | sync_state::UNMATCHED | sync_state::UNVERIFIED => {
                SyncRecordReaction {
                    refresh_mdns: true,
                    ..SyncRecordReaction::default()
                }
            }
            sync_state::CONNECTED => SyncRecordReaction {
                reset_polling_backoff: true,
                // Verify at once: the peer may have trusted this device on its side
                // (`trustSyncInfo` writes CONNECTED) before this device ever sent a heartbeat.
                trigger_resolve: true,
                ..SyncRecordReaction::default()
            },
            // CONNECTING: the resolver finishes the pass by itself, and polling picks up a pass
            // that never finished (an app restart).
            _ => SyncRecordReaction::default(),
        };
    }

    if !host_info_list_equal(&previous.host_info_list, &current.host_info_list)
        && current.connect_state == sync_state::CONNECTED
    {
        return SyncRecordReaction {
            trigger_resolve: true,
            ..SyncRecordReaction::default()
        };
    }

    SyncRecordReaction::default()
}

/// What the handler's tasks share: everything needed to emit an event with a callback.
#[derive(Clone)]
struct Emitter {
    emit_event: EventSender,
    version_relation: Arc<watch::Sender<VersionRelation>>,
    sync_polling_manager: Arc<SyncPollingManager>,
}

impl Emitter {
    fn emit(&self, event: SyncEvent) {
        // Fails only once the manager has stopped, when nothing is resolved any more.
        let _ = self.emit_event.send(event);
    }

    fn resolve(&self, sync_runtime_info: SyncRuntimeInfo, callback: ResolveCallback) {
        self.emit(SyncEvent::Resolve {
            sync_runtime_info,
            callback,
        });
    }

    /// Kotlin `createCallback`: a manual resolve, which never moves the polling backoff.
    fn callback(&self, on_complete: Option<oneshot::Sender<i32>>) -> ResolveCallback {
        ResolveCallback::new(self.version_relation.clone(), None, on_complete)
    }

    /// Kotlin `createCallback` with `onReconnectFailure`: used by `fast_reconnect` so a
    /// failed immediate attempt falls back to the short retry step while preserving any
    /// already-scheduled earlier poll deadline.
    fn reconnect_callback(&self) -> ResolveCallback {
        self.callback(None)
            .with_reconnect_failure(self.sync_polling_manager.clone())
    }

    /// Kotlin `createPollingCallback`: a failed poll moves the backoff.
    fn polling_callback(&self) -> ResolveCallback {
        ResolveCallback::new(
            self.version_relation.clone(),
            Some(self.sync_polling_manager.clone()),
            None,
        )
    }

    fn handle_first_value(&self, current: SyncRuntimeInfo) {
        // The resolver handles every state
        self.resolve(current, self.callback(None));
    }

    fn handle_value_change(&self, previous: &SyncRuntimeInfo, current: SyncRuntimeInfo) {
        let reaction = decide_runtime_info_change(previous, &current);
        if reaction.reset_polling_backoff {
            self.sync_polling_manager.reset();
        }
        if reaction.refresh_mdns {
            self.emit(SyncEvent::RefreshSyncInfo {
                app_instance_id: current.app_instance_id.clone(),
                host_info_list: current.host_info_list.clone(),
            });
        }
        if reaction.trigger_resolve {
            self.resolve(current, self.callback(None));
        }
    }
}

pub struct SyncHandler {
    sync_runtime_info: watch::Sender<SyncRuntimeInfo>,
    emitter: Emitter,
    /// The record watcher and the polling loop (Kotlin's handler scope).
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl SyncHandler {
    /// Starts watching `sync_runtime_info` and polling. Must run inside a tokio runtime.
    pub fn new(sync_runtime_info: SyncRuntimeInfo, emit_event: EventSender) -> Self {
        let sync_runtime_info = watch::Sender::new(sync_runtime_info);
        let emitter = Emitter {
            emit_event,
            version_relation: Arc::new(watch::Sender::new(VersionRelation::EqualTo)),
            sync_polling_manager: Arc::new(SyncPollingManager::new()),
        };

        let mut receiver = sync_runtime_info.subscribe();
        let watcher = emitter.clone();
        let watch_task = tokio::spawn(async move {
            let mut previous = receiver.borrow_and_update().clone();
            watcher.handle_first_value(previous.clone());
            while receiver.changed().await.is_ok() {
                let current = receiver.borrow_and_update().clone();
                watcher.handle_value_change(&previous, current.clone());
                previous = current;
            }
        });

        let poller = emitter.clone();
        let current = sync_runtime_info.subscribe();
        let poll_task = emitter.sync_polling_manager.start_polling_resolve(move || {
            let sync_runtime_info = current.borrow().clone();
            poller.resolve(sync_runtime_info, poller.polling_callback());
            async {}
        });

        Self {
            sync_runtime_info,
            emitter,
            tasks: Mutex::new(vec![watch_task, poll_task]),
        }
    }

    pub fn current_sync_runtime_info(&self) -> SyncRuntimeInfo {
        self.sync_runtime_info.borrow().clone()
    }

    pub fn subscribe_sync_runtime_info(&self) -> watch::Receiver<SyncRuntimeInfo> {
        self.sync_runtime_info.subscribe()
    }

    pub fn subscribe_version_relation(&self) -> watch::Receiver<VersionRelation> {
        self.emitter.version_relation.subscribe()
    }

    pub fn current_version_relation(&self) -> VersionRelation {
        *self.emitter.version_relation.borrow()
    }

    /// A new stored record of the device. An unchanged one is ignored, as a `StateFlow` does.
    pub fn update_sync_runtime_info(&self, sync_runtime_info: SyncRuntimeInfo) {
        self.sync_runtime_info.send_if_modified(|current| {
            let changed = *current != sync_runtime_info;
            if changed {
                *current = sync_runtime_info;
            }
            changed
        });
    }

    /// The address the device is connected on. Without one, resolves first and waits up to
    /// five seconds for that to find one.
    pub async fn get_connect_host_address(&self) -> Option<String> {
        if let Some(address) = self.current_sync_runtime_info().connect_host_address {
            return Some(address);
        }
        let (on_complete, completed) = oneshot::channel();
        self.emitter.resolve(
            self.current_sync_runtime_info(),
            self.emitter.callback(Some(on_complete)),
        );
        // Completes when the resolver drops the callback, whatever the outcome
        let _ = tokio::time::timeout(CONNECT_HOST_TIMEOUT, completed).await;
        self.current_sync_runtime_info().connect_host_address
    }

    pub fn force_resolve(&self) {
        self.emitter.emit(SyncEvent::ForceResolve {
            sync_runtime_info: self.current_sync_runtime_info(),
            callback: self.emitter.callback(None),
        });
    }

    /// Forces an immediate resolve and awaits completion (Kotlin `SyncHandler.resolveSync`).
    /// Returns `Some(final_connect_state)` when the resolver ran to completion, or `None`
    /// if the event was skipped, failed with an error, or cancelled.
    pub async fn refresh_resolve(&self) -> Option<i32> {
        let (on_complete, completed) = oneshot::channel();
        self.emitter.emit(SyncEvent::ForceResolve {
            sync_runtime_info: self.current_sync_runtime_info(),
            callback: self.emitter.callback(Some(on_complete)),
        });
        completed.await.ok()
    }

    /// Discovery-driven fast reconnect, for when mDNS sees a paired but disconnected peer
    /// again or a user-initiated reconnect triggers: clears the failure backoff without
    /// pushing any already-scheduled earlier poll further out, then resolves at once and
    /// falls back to the short retry step if this attempt still lands in `DISCONNECTED`.
    pub fn fast_reconnect(&self) {
        self.emitter
            .sync_polling_manager
            .reset_backoff_preserving_earlier_deadline();
        self.emitter.emit(SyncEvent::ForceResolve {
            sync_runtime_info: self.current_sync_runtime_info(),
            callback: self.emitter.reconnect_callback(),
        });
    }

    pub fn update_allow_send(&self, allow_send: bool) {
        self.emitter.emit(SyncEvent::UpdateAllowSend {
            sync_runtime_info: self.current_sync_runtime_info(),
            allow_send,
        });
    }

    pub fn update_allow_receive(&self, allow_receive: bool) {
        self.emitter.emit(SyncEvent::UpdateAllowReceive {
            sync_runtime_info: self.current_sync_runtime_info(),
            allow_receive,
        });
    }

    pub fn update_note_name(&self, note_name: String) {
        self.emitter.emit(SyncEvent::UpdateNoteName {
            sync_runtime_info: self.current_sync_runtime_info(),
            note_name,
        });
    }

    /// Tells the peer this device is going offline and waits until that is done (or the
    /// manager stopped). The caller sets the deadline and then stops the handler.
    pub async fn notify_exit(&self) {
        let (completion, completed) = oneshot::channel();
        self.emitter.emit(SyncEvent::NotifyExit {
            sync_runtime_info: self.current_sync_runtime_info(),
            completion,
        });
        let _ = completed.await;
    }

    pub fn mark_exit(&self, ws_session_id: Option<u64>) {
        self.emitter.emit(SyncEvent::MarkExit {
            sync_runtime_info: self.current_sync_runtime_info(),
            ws_session_id,
        });
    }

    pub fn remove_device(&self) {
        self.emitter.emit(SyncEvent::RemoveDevice {
            sync_runtime_info: self.current_sync_runtime_info(),
        });
    }

    /// Stops watching and polling (Kotlin `cancelScope`). Also done on drop.
    pub fn cancel_scope(&self) {
        for task in self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
    }

    #[cfg(test)]
    pub(crate) fn tasks_finished(&self) -> bool {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    #[cfg(test)]
    pub(crate) fn sync_polling_manager(&self) -> &Arc<SyncPollingManager> {
        &self.emitter.sync_polling_manager
    }
}

impl Drop for SyncHandler {
    fn drop(&mut self) {
        self.cancel_scope();
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::dto::sync::HostInfo;

    use super::*;
    use crate::sync::test_support::{Device, LOOPBACK, host};

    struct Harness {
        handler: SyncHandler,
        events: mpsc::UnboundedReceiver<SyncEvent>,
        info: SyncRuntimeInfo,
    }

    impl Harness {
        async fn new(state: i32, connect_host: Option<&str>) -> Self {
            let device = Device::new("desktop");
            let info = device.know_as("phone", 13129, vec![host(LOOPBACK, 1)], state, connect_host);
            let (sender, events) = mpsc::unbounded_channel();
            let handler = SyncHandler::new(info.clone(), sender);
            let mut harness = Self {
                handler,
                events,
                info,
            };
            assert_eq!(harness.next().await, "Resolve", "the first value resolves");
            harness
        }

        /// The next event's name.
        async fn next(&mut self) -> &'static str {
            let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("an event")
                .expect("the channel is open");
            event.name()
        }

        async fn assert_quiet(&mut self) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(self.events.try_recv().is_err(), "no event expected");
        }

        fn change(&mut self, change: impl FnOnce(&mut SyncRuntimeInfo)) {
            change(&mut self.info);
            self.info.modify_time += 1;
            self.handler.update_sync_runtime_info(self.info.clone());
        }
    }

    #[tokio::test]
    async fn a_new_port_resolves() {
        let mut h = Harness::new(sync_state::DISCONNECTED, None).await;
        h.change(|info| info.port = 13130);
        assert_eq!(h.next().await, "Resolve");
    }

    #[tokio::test]
    async fn a_new_address_resolves_only_while_connected() {
        let mut h = Harness::new(sync_state::CONNECTED, Some(LOOPBACK)).await;
        h.change(|info| info.connect_host_address = Some("10.0.0.2".into()));
        assert_eq!(h.next().await, "Resolve");

        // A failing pass thrashing the address must not loop
        let mut h = Harness::new(sync_state::CONNECTING, Some(LOOPBACK)).await;
        h.change(|info| info.connect_host_address = Some("10.0.0.2".into()));
        h.assert_quiet().await;
    }

    #[tokio::test]
    async fn state_changes() {
        // Connected: the backoff resets and the connection is verified
        let mut h = Harness::new(sync_state::CONNECTING, Some(LOOPBACK)).await;
        h.handler.sync_polling_manager().fail();
        h.change(|info| info.connect_state = sync_state::CONNECTED);
        assert_eq!(h.next().await, "Resolve");
        assert_eq!(h.handler.sync_polling_manager().current_fail_count(), 0);

        // A dropped connection asks mDNS to refresh the peer and reconnects at once
        h.change(|info| info.connect_state = sync_state::DISCONNECTED);
        assert_eq!(h.next().await, "RefreshSyncInfo");
        assert_eq!(h.next().await, "Resolve");

        // A failed attempt asks mDNS to refresh and waits for polling without moving the backoff
        h.change(|info| info.connect_state = sync_state::CONNECTING);
        h.assert_quiet().await;
        h.change(|info| info.connect_state = sync_state::DISCONNECTED);
        assert_eq!(h.next().await, "RefreshSyncInfo");
        h.assert_quiet().await;
        assert_eq!(h.handler.sync_polling_manager().current_fail_count(), 0);

        for state in [
            sync_state::UNVERIFIED,
            sync_state::INCOMPATIBLE,
            sync_state::UNMATCHED,
        ] {
            h.change(|info| info.connect_state = state);
            assert_eq!(h.next().await, "RefreshSyncInfo");
            h.assert_quiet().await;
        }
    }

    #[tokio::test]
    async fn new_addresses_resolve_only_while_connected() {
        let new_hosts = vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.9".into(),
            last_seen: 2,
        }];
        let mut h = Harness::new(sync_state::CONNECTED, Some(LOOPBACK)).await;
        let hosts = new_hosts.clone();
        h.change(|info| info.host_info_list = hosts);
        assert_eq!(h.next().await, "Resolve");

        let mut h = Harness::new(sync_state::DISCONNECTED, None).await;
        h.change(|info| info.host_info_list = new_hosts);
        h.assert_quiet().await;

        // Only a recency stamp changed: the same addresses
        let mut h = Harness::new(sync_state::CONNECTED, Some(LOOPBACK)).await;
        h.change(|info| info.host_info_list[0].last_seen = 99);
        h.assert_quiet().await;
    }

    #[tokio::test]
    async fn an_unchanged_record_is_ignored() {
        let mut h = Harness::new(sync_state::CONNECTED, Some(LOOPBACK)).await;
        h.handler.update_sync_runtime_info(h.info.clone());
        h.assert_quiet().await;
    }

    #[tokio::test]
    async fn manual_requests() {
        let mut h = Harness::new(sync_state::DISCONNECTED, None).await;
        h.handler.force_resolve();
        assert_eq!(h.next().await, "ForceResolve");

        h.handler.sync_polling_manager().fail();
        h.handler.fast_reconnect();
        assert_eq!(h.next().await, "ForceResolve");
        assert_eq!(h.handler.sync_polling_manager().current_fail_count(), 0);
    }

    #[tokio::test]
    async fn the_connect_address_waits_for_a_resolve_only_when_unknown() {
        let h = Harness::new(sync_state::CONNECTED, Some(LOOPBACK)).await;
        assert_eq!(
            h.handler.get_connect_host_address().await.as_deref(),
            Some(LOOPBACK)
        );

        let mut h = Harness::new(sync_state::DISCONNECTED, None).await;
        let resolver = async {
            let event = h.events.recv().await.unwrap();
            // The resolver found an address, then finished with the event
            let mut info = h.info.clone();
            info.connect_host_address = Some(LOOPBACK.into());
            h.handler.update_sync_runtime_info(info);
            drop(event);
        };
        let (address, ()) = tokio::join!(h.handler.get_connect_host_address(), resolver);
        assert_eq!(address.as_deref(), Some(LOOPBACK));
    }

    #[tokio::test(start_paused = true)]
    async fn polls_carry_the_backoff_and_stop_with_the_handler() {
        let device = Device::new("desktop");
        let info = device.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let (sender, mut events) = mpsc::unbounded_channel();
        let handler = SyncHandler::new(info, sender);
        events.recv().await.unwrap();

        tokio::time::advance(Duration::from_secs(60)).await;
        let SyncEvent::Resolve { callback, .. } = events.recv().await.unwrap() else {
            panic!("a poll is a Resolve");
        };
        callback.mark_poll_failure();
        assert_eq!(handler.sync_polling_manager().current_fail_count(), 1);

        handler.cancel_scope();
        tokio::time::advance(Duration::from_secs(600)).await;
        assert!(events.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn fast_reconnect_failure_triggers_short_retry_without_affecting_manual_force_resolve() {
        let device = Device::new("desktop");
        let info = device.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
        let (sender, mut events) = mpsc::unbounded_channel();
        let handler = SyncHandler::new(info, sender);
        events.recv().await.unwrap(); // initial Resolve

        // Manual force_resolve does not move backoff on reconnect failure.
        handler.force_resolve();
        let SyncEvent::ForceResolve { callback, .. } = events.recv().await.unwrap() else {
            panic!("expected ForceResolve");
        };
        callback.mark_reconnect_failure();
        assert_eq!(handler.sync_polling_manager().current_fail_count(), 0);

        // fast_reconnect resets backoff, then on DISCONNECTED moves to step 1 (1_500ms).
        handler.sync_polling_manager().fail();
        handler.sync_polling_manager().fail();
        handler.fast_reconnect();
        assert_eq!(handler.sync_polling_manager().current_fail_count(), 0);
        let SyncEvent::ForceResolve { callback, .. } = events.recv().await.unwrap() else {
            panic!("expected ForceResolve");
        };
        callback.mark_reconnect_failure();
        assert_eq!(handler.sync_polling_manager().current_fail_count(), 1);
        handler.cancel_scope();
    }

    #[test]
    fn pure_decide_runtime_info_change_covers_all_transitions() {
        let device = Device::new("desktop");
        let base = device.know_as(
            "phone",
            13129,
            vec![host("10.0.0.2", 1)],
            sync_state::CONNECTED,
            Some("10.0.0.2"),
        );

        // Port change resolves immediately.
        let mut port_changed = base.clone();
        port_changed.port = 13130;
        assert_eq!(
            decide_runtime_info_change(&base, &port_changed),
            SyncRecordReaction {
                reset_polling_backoff: false,
                refresh_mdns: false,
                trigger_resolve: true,
            }
        );

        // Connected -> Disconnected triggers both mDNS refresh and immediate resolve.
        let mut dropped = base.clone();
        dropped.connect_state = sync_state::DISCONNECTED;
        assert_eq!(
            decide_runtime_info_change(&base, &dropped),
            SyncRecordReaction {
                reset_polling_backoff: false,
                refresh_mdns: true,
                trigger_resolve: true,
            }
        );

        // Connecting -> Disconnected refreshes mDNS only (leaves retry to polling backoff).
        let mut connecting = base.clone();
        connecting.connect_state = sync_state::CONNECTING;
        assert_eq!(
            decide_runtime_info_change(&connecting, &dropped),
            SyncRecordReaction {
                reset_polling_backoff: false,
                refresh_mdns: true,
                trigger_resolve: false,
            }
        );

        // Disconnected -> Connected resets backoff and triggers verification resolve.
        assert_eq!(
            decide_runtime_info_change(&dropped, &base),
            SyncRecordReaction {
                reset_polling_backoff: true,
                refresh_mdns: false,
                trigger_resolve: true,
            }
        );

        // Recency-only host_info_list change produces no action.
        let mut recency_only = base.clone();
        recency_only.host_info_list[0].last_seen = 99;
        assert_eq!(
            decide_runtime_info_change(&base, &recency_only),
            SyncRecordReaction::default()
        );
    }
}
