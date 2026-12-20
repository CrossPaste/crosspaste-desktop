//! Serial background cache for locally captured source application icons.
//!
//! Port of Kotlin's `@Synchronized saveImagePathByApp`: deduplicates pending saves by source name
//! and renders icons serially off the async executor so concurrent captures do not allocate
//! multiple large platform icon buffers at once.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use crosspaste_platform::pasteboard::Pasteboard;
use crosspaste_storage::paste::SourceIcon;
use crosspaste_storage::path::UserDataPathProvider;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, warn};

#[derive(Default)]
struct IconSaveQueue {
    pending: VecDeque<(String, String)>,
    tracked: HashSet<String>,
}

pub(super) struct SourceIconSaver {
    pasteboard: Arc<dyn Pasteboard>,
    local_app_instance_id: String,
    paths: Arc<UserDataPathProvider>,
    queue: Mutex<IconSaveQueue>,
    notify: Notify,
    job: Mutex<Option<JoinHandle<()>>>,
}

impl SourceIconSaver {
    pub(super) fn new(
        pasteboard: Arc<dyn Pasteboard>,
        local_app_instance_id: String,
        paths: Arc<UserDataPathProvider>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pasteboard,
            local_app_instance_id,
            paths,
            queue: Mutex::new(IconSaveQueue::default()),
            notify: Notify::new(),
            job: Mutex::new(None),
        })
    }

    pub(super) fn start(self: &Arc<Self>) {
        let mut job = self
            .job
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if job.as_ref().is_none_or(JoinHandle::is_finished) {
            *job = Some(tokio::spawn(self.clone().run()));
        }
    }

    pub(super) fn stop(&self) {
        if let Some(job) = self
            .job
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            job.abort();
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.pending.clear();
        queue.tracked.clear();
    }

    /// Enqueues a best-effort background save of the active application's icon into managed local
    /// icon storage (`icons/<local_app_instance_id>/<source>.png`), so peers can fetch it via
    /// `/pull/icon/{source}` or receive it on file push.
    pub(super) fn schedule(&self, bundle_id: String, name: String) {
        if SourceIcon::new(&self.paths, &self.local_app_instance_id, &name).is_none() {
            debug!("Skipping source icon save for unsafe name: {name:?}");
            return;
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.tracked.insert(name.clone()) {
            queue.pending.push_back((bundle_id, name));
            drop(queue);
            self.notify.notify_one();
        }
    }

    pub(super) async fn run(self: Arc<Self>) {
        loop {
            let next = {
                self.queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .pending
                    .pop_front()
            };
            let Some((bundle_id, name)) = next else {
                self.notify.notified().await;
                continue;
            };
            let pasteboard = self.pasteboard.clone();
            let paths = self.paths.clone();
            let local_id = self.local_app_instance_id.clone();
            let name_for_task = name.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                save_app_icon_blocking(
                    pasteboard.as_ref(),
                    &paths,
                    &local_id,
                    &bundle_id,
                    &name_for_task,
                );
            })
            .await
            {
                error!("Failed to save app icon for {name}: {error}");
            }
            self.queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tracked
                .remove(&name);
        }
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tracked
            .is_empty()
    }
}

fn save_app_icon_blocking(
    pasteboard: &dyn Pasteboard,
    paths: &UserDataPathProvider,
    local_id: &str,
    bundle_id: &str,
    name: &str,
) {
    let Some(icon) = SourceIcon::new(paths, local_id, name) else {
        return;
    };
    match icon.is_cached() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            warn!("Failed to inspect cached icon for {name} ({bundle_id}): {error}");
            return;
        }
    }
    let Some(png) = pasteboard.app_icon_png(bundle_id) else {
        debug!("No icon available for {name} ({bundle_id})");
        return;
    };
    if let Err(error) = icon.store(&png) {
        warn!("Failed to save app icon for {name} ({bundle_id}): {error}");
    }
}
