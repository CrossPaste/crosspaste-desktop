//! Kotlin `PastePullTrigger`: one recent-window pull as each device becomes eligible.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crosspaste_storage::sync::SyncRuntimeInfo;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

use super::paste_pull_service::{PastePullService, can_pull_from};
use super::sync_manager::SyncManager;

pub struct PastePullTrigger {
    sync_manager: Arc<SyncManager>,
    pull_service: Arc<PastePullService>,
    enabled: bool,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    task: Option<JoinHandle<()>>,
}

impl PastePullTrigger {
    pub fn new(
        sync_manager: Arc<SyncManager>,
        pull_service: Arc<PastePullService>,
        enabled: bool,
    ) -> Self {
        Self {
            sync_manager,
            pull_service,
            enabled,
            config_manager: None,
            task: None,
        }
    }

    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    pub fn start(&mut self) {
        if self.task.is_some() {
            return;
        }
        if self.config_manager.is_none() && !self.enabled {
            return;
        }
        let devices = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        let service = self.pull_service.clone();
        let config_manager = self.config_manager.clone();
        let static_enabled = self.enabled;
        // Product design: catch-up history pull only triggers on startup / peer connection
        // transitions, not retroactively for already-connected peers when `enableAutoPastePull`
        // is toggled mid-session.
        self.task = Some(tokio::spawn(collect(devices, move |peer| {
            let service = service.clone();
            let config_manager = config_manager.clone();
            async move {
                let enabled = config_manager
                    .as_ref()
                    .map_or(static_enabled, |m| m.current().sync.enable_auto_paste_pull);
                if enabled {
                    service.pull_device(&peer).await;
                }
            }
        })));
    }

    pub async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for PastePullTrigger {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Worker {
    trigger: mpsc::Sender<()>,
    task: AbortHandle,
}

async fn collect<F, Fut>(mut devices: watch::Receiver<Vec<SyncRuntimeInfo>>, pull: F)
where
    F: Fn(String) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut workers = HashMap::<String, Worker>::new();
    // Dropping the collector also cancels all workers.
    let mut running = JoinSet::new();
    let mut pullable = HashSet::new();
    loop {
        {
            let devices = devices.borrow_and_update();
            let present: HashSet<_> = devices.iter().map(|info| &info.app_instance_id).collect();
            workers.retain(|peer, worker| {
                let keep = present.contains(peer);
                if !keep {
                    worker.task.abort();
                }
                keep
            });
            let now_pullable: HashSet<_> = devices
                .iter()
                .filter(|info| can_pull_from(info))
                .map(|info| info.app_instance_id.clone())
                .collect();
            for peer in now_pullable.difference(&pullable) {
                let worker = workers.entry(peer.clone()).or_insert_with(|| {
                    let (trigger, mut signals) = mpsc::channel(1);
                    let peer = peer.clone();
                    let pull = pull.clone();
                    let task = running.spawn(async move {
                        while signals.recv().await.is_some() {
                            pull(peer.clone()).await;
                        }
                    });
                    Worker { trigger, task }
                });
                // A full channel already has the single follow-up pull queued.
                let _ = worker.trigger.try_send(());
            }
            pullable = now_pullable;
        }
        loop {
            tokio::select! {
                changed = devices.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                Some(_) = running.join_next() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crosspaste_storage::sync::sync_state;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::sync::test_support::Device;

    async fn update(
        devices: &watch::Sender<Vec<SyncRuntimeInfo>>,
        info: &SyncRuntimeInfo,
        state: i32,
        allow_receive: bool,
    ) {
        devices.send_replace(vec![SyncRuntimeInfo {
            connect_state: state,
            allow_receive,
            ..info.clone()
        }]);
        // Let the collector see each transition before sending the next one.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn same_peer_triggers_coalesce_without_overlap_and_respect_allow_receive() {
        let desktop = Device::new("desktop");
        let info = desktop.know_as("phone", 1, Vec::new(), sync_state::CONNECTED, None);
        let (devices, changes) = watch::channel(Vec::new());
        let (started, mut pulls) = mpsc::unbounded_channel();
        let finish = Arc::new(Semaphore::new(0));
        let task = tokio::spawn(collect(changes, {
            let finish = finish.clone();
            move |peer| {
                let finish = finish.clone();
                let started = started.clone();
                async move {
                    started.send(peer).unwrap();
                    finish.acquire().await.unwrap().forget();
                }
            }
        }));

        update(&devices, &info, sync_state::CONNECTED, false).await;
        assert!(pulls.try_recv().is_err());
        update(&devices, &info, sync_state::CONNECTED, true).await;
        assert_eq!(pulls.recv().await.as_deref(), Some("phone"));
        for _ in 0..3 {
            update(&devices, &info, sync_state::DISCONNECTED, true).await;
            update(&devices, &info, sync_state::CONNECTED, true).await;
        }
        assert!(pulls.try_recv().is_err());
        finish.add_permits(1);
        assert_eq!(pulls.recv().await.as_deref(), Some("phone"));
        finish.add_permits(1);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(pulls.try_recv().is_err());
        drop(devices);
        task.await.unwrap();
    }
}
