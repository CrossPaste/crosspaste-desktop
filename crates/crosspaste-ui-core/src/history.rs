use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crosspaste_app::paste::paste_service::PasteService;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::warn;

use crate::error::UiError;
use crate::model::{HistoryCursor, HistoryQuery, HistorySnapshot, PasteCardViewModel};

const SUBSCRIPTION_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Callback interface for receiving coalesced [`HistorySnapshot`] updates.
///
/// Implementations must return promptly and must not block on locks owned by the presentation
/// layer. Native shells typically dispatch the received snapshot onto their UI main thread/actor.
pub trait HistoryListener: Send + Sync {
    fn on_snapshot(&self, snapshot: HistorySnapshot);
}

#[derive(Debug, Clone)]
pub(crate) struct HistoryPageResult {
    pub items: Vec<PasteCardViewModel>,
    pub next_cursor: Option<HistoryCursor>,
}

pub(crate) trait HistoryDataSource: Send + Sync {
    fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError>;
    fn subscribe_changes(&self) -> watch::Receiver<u64>;
}

pub(crate) struct PasteServiceHistoryDataSource {
    service: Arc<PasteService>,
}

impl PasteServiceHistoryDataSource {
    pub(crate) fn new(service: Arc<PasteService>) -> Self {
        Self { service }
    }
}

impl HistoryDataSource for PasteServiceHistoryDataSource {
    fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError> {
        let page = self.service.query_page(&query.to_paste_page_query())?;
        let assets = self.service.asset_resolver();
        let items = page
            .items
            .iter()
            .map(|paste| PasteCardViewModel::from_paste_data(paste, assets))
            .collect();
        Ok(HistoryPageResult {
            items,
            next_cursor: page.next_cursor.map(HistoryCursor::from),
        })
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.service.subscribe_changes()
    }
}

#[derive(Clone)]
struct AcceptedQuery {
    request_id: u64,
    query: HistoryQuery,
}

#[derive(Clone)]
struct PublishedSnapshot {
    request_id: u64,
    snapshot: HistorySnapshot,
}

struct SubscriptionCoord {
    latest_generation: u64,
    latest_request_id: u64,
    next_revision: u64,
    last_published_request_id: u64,
}

struct SubscriptionState {
    cancelled: AtomicBool,
    latest_request_id: AtomicU64,
    cancel_tx: watch::Sender<bool>,
    host_cancel_rx: watch::Receiver<bool>,
    query_tx: watch::Sender<AcceptedQuery>,
    snapshot_tx: watch::Sender<Option<PublishedSnapshot>>,
    coord: Mutex<SubscriptionCoord>,
}

impl SubscriptionState {
    fn new(initial_query: HistoryQuery, host_cancel_rx: watch::Receiver<bool>) -> Self {
        let initial_gen = initial_query.generation;
        let (cancel_tx, _) = watch::channel(false);
        let (query_tx, _) = watch::channel(AcceptedQuery {
            request_id: 1,
            query: initial_query,
        });
        let (snapshot_tx, _) = watch::channel(None);
        Self {
            cancelled: AtomicBool::new(false),
            latest_request_id: AtomicU64::new(1),
            cancel_tx,
            host_cancel_rx,
            query_tx,
            snapshot_tx,
            coord: Mutex::new(SubscriptionCoord {
                latest_generation: initial_gen,
                latest_request_id: 1,
                next_revision: 0,
                last_published_request_id: 0,
            }),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || *self.host_cancel_rx.borrow()
    }

    fn is_current_request(&self, request_id: u64) -> bool {
        self.latest_request_id.load(Ordering::Acquire) == request_id
    }

    fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.cancel_tx.send_replace(true);
        }
    }

    fn set_query(&self, query: HistoryQuery) {
        if self.is_cancelled() {
            return;
        }
        // Serialize generation check, request ID assignment, and watch publication under one lock
        // so an older caller can never overwrite a newer query in `query_tx`, and equal-generation
        // replacements receive distinct monotonic request IDs.
        let mut coord = self
            .coord
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_cancelled() || query.generation < coord.latest_generation {
            return;
        }
        coord.latest_generation = query.generation;
        coord.latest_request_id = coord.latest_request_id.saturating_add(1);
        self.latest_request_id
            .store(coord.latest_request_id, Ordering::Release);
        let accepted = AcceptedQuery {
            request_id: coord.latest_request_id,
            query,
        };
        let _ = self.query_tx.send_replace(accepted);
    }

    fn try_publish(&self, request_id: u64, generation: u64, page: HistoryPageResult) -> bool {
        if self.is_cancelled() {
            return false;
        }
        let mut coord = self
            .coord
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_cancelled()
            || request_id != coord.latest_request_id
            || request_id < coord.last_published_request_id
        {
            return false;
        }
        coord.next_revision = coord.next_revision.saturating_add(1);
        coord.last_published_request_id = request_id;
        let has_more = page.next_cursor.is_some();
        let snapshot = HistorySnapshot {
            revision: coord.next_revision,
            query_generation: generation,
            items: page.items,
            next_cursor: page.next_cursor,
            has_more,
        };
        let _ = self.snapshot_tx.send_replace(Some(PublishedSnapshot {
            request_id,
            snapshot,
        }));
        true
    }
}

/// Handle controlling a live history subscription.
///
/// Dropping or calling [`Self::cancel`] immediately stops delivery and releases the listener.
pub struct SubscriptionHandle {
    state: Arc<SubscriptionState>,
}

impl SubscriptionHandle {
    /// Replaces the active query for this subscription.
    ///
    /// Queries with a `generation` older than the latest accepted generation are ignored.
    pub fn set_query(&self, query: HistoryQuery) {
        self.state.set_query(query);
    }

    /// Cancels this subscription and stops further snapshot delivery. Safe to call more than once.
    pub fn cancel(&self) {
        self.state.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.is_cancelled()
    }
}

impl Drop for SubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) struct HistoryService {
    data_source: Arc<dyn HistoryDataSource>,
    runtime: Handle,
    host_cancel_tx: watch::Sender<bool>,
    one_shot_revision: AtomicU64,
    active_subscriptions: Mutex<Vec<Weak<SubscriptionState>>>,
    active_tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl HistoryService {
    pub(crate) fn new(service: Arc<PasteService>, runtime: Handle) -> Self {
        Self::with_data_source(
            Arc::new(PasteServiceHistoryDataSource::new(service)),
            runtime,
        )
    }

    pub(crate) fn with_data_source(
        data_source: Arc<dyn HistoryDataSource>,
        runtime: Handle,
    ) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            data_source,
            runtime,
            host_cancel_tx,
            one_shot_revision: AtomicU64::new(0),
            active_subscriptions: Mutex::new(Vec::new()),
            active_tasks: Mutex::new(Vec::new()),
        }
    }

    /// Executes a one-shot bounded history or search query with `(created_at_ms, id)` pagination.
    pub(crate) fn query_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        if *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let page = self.data_source.query_page(&query)?;
        let revision = self
            .one_shot_revision
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let has_more = page.next_cursor.is_some();
        Ok(HistorySnapshot {
            revision,
            query_generation: query.generation,
            items: page.items,
            next_cursor: page.next_cursor,
            has_more,
        })
    }

    /// Starts a reactive, watch-coalesced history subscription that immediately delivers the
    /// initial snapshot and subsequent updates on database mutations or query changes.
    pub(crate) fn subscribe(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<SubscriptionHandle, UiError> {
        if *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }

        let host_cancel_rx = self.host_cancel_tx.subscribe();
        let state = Arc::new(SubscriptionState::new(
            initial_query,
            host_cancel_rx.clone(),
        ));
        let db_changes_rx = self.data_source.subscribe_changes();
        // Subscribe to `query_tx` and `snapshot_tx` *before* spawning either task so the delivery
        // task can never miss a first snapshot published before it starts polling, and the
        // producer always starts from the latest query in `query_tx`.
        let query_rx = state.query_tx.subscribe();
        let snapshot_rx = state.snapshot_tx.subscribe();

        let producer_handle = self.runtime.spawn(run_producer(
            self.data_source.clone(),
            state.clone(),
            query_rx,
            db_changes_rx,
            host_cancel_rx.clone(),
        ));
        let delivery_handle = self.runtime.spawn(run_delivery(
            state.clone(),
            listener,
            snapshot_rx,
            host_cancel_rx,
        ));

        {
            let mut subs = self
                .active_subscriptions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            subs.retain(|weak| weak.strong_count() > 0);
            subs.push(Arc::downgrade(&state));
        }

        let mut tasks = self
            .active_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.retain(|handle| !handle.is_finished());
        tasks.push(producer_handle);
        tasks.push(delivery_handle);

        Ok(SubscriptionHandle { state })
    }

    /// Cancels all active subscriptions and waits briefly for their tasks to exit and drop
    /// database/listener references. Must be called outside the Tokio runtime context (or via
    /// `AppHost::shutdown`).
    pub(crate) fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
        let subs: Vec<Weak<SubscriptionState>> = {
            let mut guard = self
                .active_subscriptions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for weak in subs {
            if let Some(state) = weak.upgrade() {
                state.cancel();
            }
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .active_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *tasks)
        };
        if handles.is_empty() {
            return;
        }
        let runtime = self.runtime.clone();
        runtime.block_on(async move {
            let _ = tokio::time::timeout(SUBSCRIPTION_SHUTDOWN_TIMEOUT, async {
                for handle in handles {
                    let _ = handle.await;
                }
            })
            .await;
        });
    }
}

async fn run_producer(
    data_source: Arc<dyn HistoryDataSource>,
    state: Arc<SubscriptionState>,
    mut query_rx: watch::Receiver<AcceptedQuery>,
    mut db_changes_rx: watch::Receiver<u64>,
    mut host_cancel_rx: watch::Receiver<bool>,
) {
    let mut cancel_rx = state.cancel_tx.subscribe();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<u64>();

    if state.is_cancelled() {
        return;
    }

    // Mark current values seen and read the latest submitted query before launching the initial
    // query, so a `set_query` call that arrived before the producer's first poll is honored.
    let _ = *db_changes_rx.borrow_and_update();
    let mut current = query_rx.borrow_and_update().clone();

    spawn_query_task(
        data_source.clone(),
        state.clone(),
        current.clone(),
        done_tx.clone(),
    );
    let mut in_flight_for_current = true;
    let mut db_dirty = false;

    loop {
        if state.is_cancelled() {
            break;
        }

        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            changed = host_cancel_rx.changed() => {
                if changed.is_err() || *host_cancel_rx.borrow() {
                    break;
                }
            }
            changed = query_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                current = query_rx.borrow_and_update().clone();
                db_dirty = false;
                // Launch the new query immediately without waiting for a slow older query.
                spawn_query_task(
                    data_source.clone(),
                    state.clone(),
                    current.clone(),
                    done_tx.clone(),
                );
                in_flight_for_current = true;
            }
            changed = db_changes_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let _ = *db_changes_rx.borrow_and_update();
                if in_flight_for_current {
                    // Coalesce all database commits that arrive while a query is already running.
                    db_dirty = true;
                } else {
                    db_dirty = false;
                    spawn_query_task(
                        data_source.clone(),
                        state.clone(),
                        current.clone(),
                        done_tx.clone(),
                    );
                    in_flight_for_current = true;
                }
            }
            Some(finished_request_id) = done_rx.recv() => {
                if finished_request_id == current.request_id {
                    if db_dirty {
                        db_dirty = false;
                        spawn_query_task(
                            data_source.clone(),
                            state.clone(),
                            current.clone(),
                            done_tx.clone(),
                        );
                        in_flight_for_current = true;
                    } else {
                        in_flight_for_current = false;
                    }
                }
            }
        }
    }
}

fn spawn_query_task(
    data_source: Arc<dyn HistoryDataSource>,
    state: Arc<SubscriptionState>,
    accepted: AcceptedQuery,
    done_tx: mpsc::UnboundedSender<u64>,
) {
    let request_id = accepted.request_id;
    let generation = accepted.query.generation;
    tokio::spawn(async move {
        let query = accepted.query;
        let query_result =
            tokio::task::spawn_blocking(move || data_source.query_page(&query)).await;
        if !state.is_cancelled() {
            match query_result {
                Ok(Ok(page)) => {
                    let _ = state.try_publish(request_id, generation, page);
                }
                Ok(Err(error)) => {
                    warn!(request_id, generation, %error, "History subscription query failed");
                }
                Err(join_error) => {
                    warn!(
                        request_id,
                        generation,
                        %join_error,
                        "History subscription query task panicked"
                    );
                }
            }
        }
        let _ = done_tx.send(request_id);
    });
}

async fn run_delivery(
    state: Arc<SubscriptionState>,
    listener: Arc<dyn HistoryListener>,
    mut snapshot_rx: watch::Receiver<Option<PublishedSnapshot>>,
    mut host_cancel_rx: watch::Receiver<bool>,
) {
    let mut cancel_rx = state.cancel_tx.subscribe();

    loop {
        if state.is_cancelled() {
            break;
        }

        // Consume any snapshot already present in `snapshot_rx` on startup or after an earlier
        // callback completed, otherwise wait for the next watch change or cancellation.
        let next_published = if snapshot_rx.has_changed().unwrap_or(false) {
            snapshot_rx.borrow_and_update().clone()
        } else {
            tokio::select! {
                biased;
                changed = cancel_rx.changed() => {
                    if changed.is_err() || *cancel_rx.borrow() {
                        break;
                    }
                    continue;
                }
                changed = host_cancel_rx.changed() => {
                    if changed.is_err() || *host_cancel_rx.borrow() {
                        break;
                    }
                    continue;
                }
                changed = snapshot_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    snapshot_rx.borrow_and_update().clone()
                }
            }
        };

        if state.is_cancelled() {
            break;
        }
        let Some(published) = next_published else {
            continue;
        };
        if !state.is_current_request(published.request_id) {
            continue;
        }

        // Keep the strong `listener` reference only in `run_delivery` and pass a `Weak` to the
        // blocking job. If cancellation arrives while the job is queued behind a busy blocking
        // pool, `run_delivery` exits and drops `listener` immediately without waiting for a
        // blocking worker to become free.
        let state_for_call = state.clone();
        let weak_listener = Arc::downgrade(&listener);
        let mut call_handle = tokio::task::spawn_blocking(move || {
            if state_for_call.is_cancelled()
                || !state_for_call.is_current_request(published.request_id)
            {
                return;
            }
            let Some(listener_for_call) = weak_listener.upgrade() else {
                return;
            };
            listener_for_call.on_snapshot(published.snapshot);
        });

        tokio::select! {
            biased;
            _ = &mut call_handle => {}
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            changed = host_cancel_rx.changed() => {
                if changed.is_err() || *host_cancel_rx.borrow() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;
    use tokio::runtime::Runtime;
    use tokio::sync::watch;

    use super::*;

    fn test_dao() -> (
        Arc<Database>,
        Arc<SqlPasteDao>,
        Arc<PasteService>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let dao = Arc::new(SqlPasteDao::new(
            AppInfo {
                app_instance_id: "local-app".into(),
                app_version: "0.1.0".into(),
                app_revision: "test".into(),
                user_name: "tester".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            db.clone(),
            paths.clone(),
        ));
        let paste_service =
            crate::build_test_paste_service("local-app", db.clone(), dao.clone(), paths);
        (db, dao, paste_service, dir)
    }

    fn insert_text(dao: &SqlPasteDao, text: &str, create_time: i64) -> i64 {
        let paste = PasteData {
            app_instance_id: "local-app".into(),
            paste_type: PasteType::TEXT.code,
            create_time,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                text.to_owned(),
                None,
            ))),
            ..Default::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    }

    struct RecordingListener {
        snapshots: Mutex<Vec<HistorySnapshot>>,
        notify: Condvar,
        delay: Duration,
        _sentinel: Option<Arc<()>>,
    }

    impl RecordingListener {
        fn new(delay: Duration, sentinel: Option<Arc<()>>) -> Self {
            Self {
                snapshots: Mutex::new(Vec::new()),
                notify: Condvar::new(),
                delay,
                _sentinel: sentinel,
            }
        }

        fn wait_until(
            &self,
            timeout: Duration,
            mut predicate: impl FnMut(&[HistorySnapshot]) -> bool,
        ) -> Vec<HistorySnapshot> {
            let deadline = Instant::now() + timeout;
            let mut guard = self.snapshots.lock().unwrap();
            while !predicate(&guard) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for snapshots; received so far: {:?}",
                    *guard
                );
                let (next_guard, _) = self.notify.wait_timeout(guard, remaining).unwrap();
                guard = next_guard;
            }
            guard.clone()
        }

        fn count(&self) -> usize {
            self.snapshots.lock().unwrap().len()
        }
    }

    impl HistoryListener for RecordingListener {
        fn on_snapshot(&self, snapshot: HistorySnapshot) {
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            let mut guard = self.snapshots.lock().unwrap();
            guard.push(snapshot);
            self.notify.notify_all();
        }
    }

    /// Gate 1: A slow older query finishing after a newer fast query must be discarded and must
    /// never overwrite the newer snapshot.
    #[test]
    fn slow_query_out_of_order_result_is_discarded() {
        struct GatedSlowGen1Source {
            inner: PasteServiceHistoryDataSource,
            gen1_started: (Mutex<bool>, Condvar),
            release_gen1: (Mutex<bool>, Condvar),
            gen1_finished: (Mutex<bool>, Condvar),
        }

        impl HistoryDataSource for GatedSlowGen1Source {
            fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError> {
                if query.generation == 1 {
                    {
                        let mut started = self.gen1_started.0.lock().unwrap();
                        *started = true;
                        self.gen1_started.1.notify_all();
                    }
                    let mut release = self.release_gen1.0.lock().unwrap();
                    while !*release {
                        release = self.release_gen1.1.wait(release).unwrap();
                    }
                    let result = self.inner.query_page(query);
                    {
                        let mut finished = self.gen1_finished.0.lock().unwrap();
                        *finished = true;
                        self.gen1_finished.1.notify_all();
                    }
                    return result;
                }
                self.inner.query_page(query)
            }

            fn subscribe_changes(&self) -> watch::Receiver<u64> {
                self.inner.subscribe_changes()
            }
        }

        let (_db, dao, paste_service, _dir) = test_dao();
        insert_text(&dao, "alpha item", 100);
        insert_text(&dao, "beta item", 200);

        let source = Arc::new(GatedSlowGen1Source {
            inner: PasteServiceHistoryDataSource::new(paste_service),
            gen1_started: (Mutex::new(false), Condvar::new()),
            release_gen1: (Mutex::new(false), Condvar::new()),
            gen1_finished: (Mutex::new(false), Condvar::new()),
        });

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::with_data_source(source.clone(), runtime.handle().clone());
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));

        // Start with slow query generation 1 ("alpha").
        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    search_text: "alpha".into(),
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        // Wait until generation 1 is actively blocked inside the data source.
        {
            let mut started = source.gen1_started.0.lock().unwrap();
            while !*started {
                started = source.gen1_started.1.wait(started).unwrap();
            }
        }

        // Submit newer fast query generation 2 ("beta") while gen 1 is still stuck.
        handle.set_query(HistoryQuery {
            generation: 2,
            search_text: "beta".into(),
            ..Default::default()
        });

        // Also submit a stale generation 1 query directly — must be ignored immediately.
        handle.set_query(HistoryQuery {
            generation: 1,
            search_text: "alpha".into(),
            ..Default::default()
        });

        // Generation 2 completes and delivers without being blocked by slow generation 1.
        let snaps = listener.wait_until(Duration::from_secs(3), |s| {
            s.iter().any(|snap| snap.query_generation == 2)
        });
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].query_generation, 2);
        assert_eq!(snaps[0].items.len(), 1);
        assert_eq!(snaps[0].items[0].preview, "beta item");

        // Now release slow generation 1 and wait for its query_page call to finish.
        {
            let mut release = source.release_gen1.0.lock().unwrap();
            *release = true;
            source.release_gen1.1.notify_all();
        }
        {
            let mut finished = source.gen1_finished.0.lock().unwrap();
            while !*finished {
                finished = source.gen1_finished.1.wait(finished).unwrap();
            }
        }

        // Give the runtime a moment to process any erroneous publication.
        std::thread::sleep(Duration::from_millis(80));
        let all_snaps = listener.snapshots.lock().unwrap().clone();
        assert_eq!(
            all_snaps.len(),
            1,
            "slow generation 1 result must be discarded; got {all_snaps:?}"
        );
        assert_eq!(all_snaps[0].query_generation, 2);

        handle.cancel();
        service.shutdown();
    }

    /// Gate 2: A rapid burst of clipboard captures must coalesce via `watch` so the UI listener
    /// receives far fewer snapshots than captures, while always converging to the latest state.
    #[test]
    fn high_frequency_captures_coalesce_to_latest_snapshot() {
        let (_db, dao, paste_service, _dir) = test_dao();
        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(paste_service, runtime.handle().clone());

        // Simulate a UI listener taking 25ms per snapshot update.
        let listener = Arc::new(RecordingListener::new(Duration::from_millis(25), None));
        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    limit: 10,
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        // Wait for initial empty snapshot.
        listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());

        // Burst-insert 60 captures rapidly.
        const BURST_COUNT: usize = 60;
        let mut last_id = 0;
        for i in 1..=BURST_COUNT {
            last_id = insert_text(&dao, &format!("capture-{i}"), 1_000 + i as i64);
        }

        // Wait until the listener converges to a snapshot whose top card is the final capture.
        let snaps = listener.wait_until(Duration::from_secs(5), |s| {
            s.last()
                .and_then(|snap| snap.items.first())
                .is_some_and(|card| card.id == last_id)
        });

        let final_snap = snaps.last().unwrap();
        assert_eq!(final_snap.items.len(), 10);
        assert_eq!(
            final_snap.items[0].preview,
            format!("capture-{BURST_COUNT}")
        );
        assert_eq!(
            final_snap.items[9].preview,
            format!("capture-{}", BURST_COUNT - 9)
        );
        assert!(final_snap.has_more);
        assert_eq!(
            final_snap.next_cursor,
            Some(HistoryCursor {
                created_at_ms: final_snap.items[9].created_at_ms,
                id: final_snap.items[9].id,
            })
        );

        // Coalescing check: 60 burst captures must NOT produce 60+ deliveries.
        assert!(
            snaps.len() < BURST_COUNT / 2,
            "expected watch coalescing to collapse {BURST_COUNT} burst captures, but received {} snapshots",
            snaps.len()
        );

        // Revisions must be strictly increasing.
        for pair in snaps.windows(2) {
            assert!(pair[1].revision > pair[0].revision);
        }

        handle.cancel();
        service.shutdown();
    }

    /// Gate 3: Cancelling or dropping `SubscriptionHandle` must stop snapshot delivery and
    /// release the `Arc<dyn HistoryListener>`.
    #[test]
    fn unsubscribe_and_drop_release_listener_and_stop_delivery() {
        let (_db, dao, paste_service, _dir) = test_dao();
        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(paste_service, runtime.handle().clone());

        let sentinel = Arc::new(());
        let weak_sentinel = Arc::downgrade(&sentinel);

        let listener = Arc::new(RecordingListener::new(Duration::ZERO, Some(sentinel)));
        let weak_listener = Arc::downgrade(&listener);

        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    limit: 20,
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        let count_before_drop = listener.count();

        // Drop our strong reference to `listener` so only the subscription tasks hold it.
        drop(listener);
        assert!(
            weak_listener.upgrade().is_some(),
            "subscription tasks should hold the listener while active"
        );

        // Dropping the handle cancels the subscription and releases the listener.
        drop(handle);

        let deadline = Instant::now() + Duration::from_secs(3);
        while weak_listener.upgrade().is_some() || weak_sentinel.upgrade().is_some() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for unsubscribed listener to be dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // Subsequent captures must not recreate or invoke the listener.
        insert_text(&dao, "after unsubscribe", 5_000);
        std::thread::sleep(Duration::from_millis(50));
        assert!(weak_listener.upgrade().is_none());
        assert_eq!(count_before_drop, 1);

        service.shutdown();
    }

    /// Verifies `(created_at_ms, id)` cursor pagination walks all pages stably, including
    /// multiple items sharing the exact same timestamp.
    #[test]
    fn cursor_pagination_walks_all_pages_stably() {
        let (_db, dao, paste_service, _dir) = test_dao();
        let id1 = insert_text(&dao, "same-ts-1", 1_000);
        let id2 = insert_text(&dao, "same-ts-2", 1_000);
        let id3 = insert_text(&dao, "same-ts-3", 1_000);
        let id4 = insert_text(&dao, "newer-4", 2_000);
        let id5 = insert_text(&dao, "oldest-5", 500);

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(paste_service, runtime.handle().clone());

        let mut collected_ids = Vec::new();
        let mut cursor = None;
        let mut pages = 0;

        loop {
            let snap = service
                .query_page(HistoryQuery {
                    generation: pages + 1,
                    limit: 2,
                    after: cursor,
                    ..Default::default()
                })
                .unwrap();
            pages += 1;
            collected_ids.extend(snap.items.iter().map(|card| card.id));
            if !snap.has_more {
                assert!(snap.next_cursor.is_none());
                break;
            }
            cursor = snap.next_cursor;
            assert!(cursor.is_some());
        }

        assert_eq!(pages, 3);
        assert_eq!(collected_ids, vec![id4, id3, id2, id1, id5]);
        service.shutdown();
    }

    /// Regression for P1: if the first snapshot is published into `snapshot_tx` before
    /// `run_delivery` is first polled, the pre-subscribed `snapshot_rx` must still deliver it.
    #[test]
    fn initial_snapshot_already_in_watch_channel_is_delivered() {
        let (_host_tx, host_rx) = watch::channel(false);
        let state = Arc::new(SubscriptionState::new(
            HistoryQuery::default(),
            host_rx.clone(),
        ));
        let snapshot_rx = state.snapshot_tx.subscribe();

        // Publish BEFORE `run_delivery` is spawned or polled.
        assert!(state.try_publish(
            1,
            0,
            HistoryPageResult {
                items: Vec::new(),
                next_cursor: None,
            }
        ));

        let runtime = Runtime::new().unwrap();
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));
        let delivery = runtime.spawn(run_delivery(
            state.clone(),
            listener.clone(),
            snapshot_rx,
            host_rx,
        ));

        let snaps = listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].revision, 1);

        state.cancel();
        runtime.block_on(delivery).unwrap();
    }

    /// Regression for P1: calling `set_query` before `run_producer` is first polled must execute
    /// the newer query rather than the stale initial query.
    #[test]
    fn set_query_before_producer_first_poll_uses_latest_query() {
        let (_db, dao, paste_service, _dir) = test_dao();
        insert_text(&dao, "alpha item", 100);
        insert_text(&dao, "beta item", 200);

        let (_host_tx, host_rx) = watch::channel(false);
        let state = Arc::new(SubscriptionState::new(
            HistoryQuery {
                generation: 0,
                search_text: "alpha".into(),
                ..Default::default()
            },
            host_rx.clone(),
        ));
        let query_rx = state.query_tx.subscribe();
        let snapshot_rx = state.snapshot_tx.subscribe();

        // Replace query BEFORE `run_producer` is spawned.
        state.set_query(HistoryQuery {
            generation: 1,
            search_text: "beta".into(),
            ..Default::default()
        });

        let runtime = Runtime::new().unwrap();
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));
        let data_source: Arc<dyn HistoryDataSource> =
            Arc::new(PasteServiceHistoryDataSource::new(paste_service));
        let db_changes_rx = data_source.subscribe_changes();

        let producer = runtime.spawn(run_producer(
            data_source,
            state.clone(),
            query_rx,
            db_changes_rx,
            host_rx.clone(),
        ));
        let delivery = runtime.spawn(run_delivery(
            state.clone(),
            listener.clone(),
            snapshot_rx,
            host_rx,
        ));

        let snaps = listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].query_generation, 1);
        assert_eq!(snaps[0].items.len(), 1);
        assert_eq!(snaps[0].items[0].preview, "beta item");

        state.cancel();
        runtime.block_on(async {
            let _ = producer.await;
            let _ = delivery.await;
        });
    }

    /// Regression for P2: a slow query replaced by another query with the *same* generation must
    /// not overwrite the newer result when the slow query finishes later.
    #[test]
    fn equal_generation_slow_query_does_not_overwrite_newer_result() {
        struct GatedAlphaSource {
            inner: PasteServiceHistoryDataSource,
            alpha_started: (Mutex<bool>, Condvar),
            release_alpha: (Mutex<bool>, Condvar),
            alpha_finished: (Mutex<bool>, Condvar),
        }

        impl HistoryDataSource for GatedAlphaSource {
            fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError> {
                if query.search_text == "alpha" {
                    {
                        let mut started = self.alpha_started.0.lock().unwrap();
                        *started = true;
                        self.alpha_started.1.notify_all();
                    }
                    let mut release = self.release_alpha.0.lock().unwrap();
                    while !*release {
                        release = self.release_alpha.1.wait(release).unwrap();
                    }
                    let result = self.inner.query_page(query);
                    {
                        let mut finished = self.alpha_finished.0.lock().unwrap();
                        *finished = true;
                        self.alpha_finished.1.notify_all();
                    }
                    return result;
                }
                self.inner.query_page(query)
            }

            fn subscribe_changes(&self) -> watch::Receiver<u64> {
                self.inner.subscribe_changes()
            }
        }

        let (_db, dao, paste_service, _dir) = test_dao();
        insert_text(&dao, "alpha item", 100);
        insert_text(&dao, "beta item", 200);

        let source = Arc::new(GatedAlphaSource {
            inner: PasteServiceHistoryDataSource::new(paste_service),
            alpha_started: (Mutex::new(false), Condvar::new()),
            release_alpha: (Mutex::new(false), Condvar::new()),
            alpha_finished: (Mutex::new(false), Condvar::new()),
        });

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::with_data_source(source.clone(), runtime.handle().clone());
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));

        // Both queries share generation 5.
        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 5,
                    search_text: "alpha".into(),
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        {
            let mut started = source.alpha_started.0.lock().unwrap();
            while !*started {
                started = source.alpha_started.1.wait(started).unwrap();
            }
        }

        handle.set_query(HistoryQuery {
            generation: 5,
            search_text: "beta".into(),
            ..Default::default()
        });

        let snaps = listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].items[0].preview, "beta item");

        {
            let mut release = source.release_alpha.0.lock().unwrap();
            *release = true;
            source.release_alpha.1.notify_all();
        }
        {
            let mut finished = source.alpha_finished.0.lock().unwrap();
            while !*finished {
                finished = source.alpha_finished.1.wait(finished).unwrap();
            }
        }

        std::thread::sleep(Duration::from_millis(80));
        let all_snaps = listener.snapshots.lock().unwrap().clone();
        assert_eq!(all_snaps.len(), 1);
        assert_eq!(all_snaps[0].items[0].preview, "beta item");

        handle.cancel();
        service.shutdown();
    }

    /// Regression for P2: a callback already queued on a saturated blocking pool must not invoke
    /// `on_snapshot` if the subscription is cancelled before the blocking worker starts it.
    #[test]
    fn queued_callback_on_busy_blocking_pool_does_not_fire_after_cancel() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();

        let blocker_started = Arc::new((Mutex::new(false), Condvar::new()));
        let release_blocker = Arc::new((Mutex::new(false), Condvar::new()));
        let bs = blocker_started.clone();
        let rb = release_blocker.clone();

        // Occupy the single blocking thread so the delivery callback stays queued.
        let blocker = runtime.spawn_blocking(move || {
            {
                let mut started = bs.0.lock().unwrap();
                *started = true;
                bs.1.notify_all();
            }
            let mut release = rb.0.lock().unwrap();
            while !*release {
                release = rb.1.wait(release).unwrap();
            }
        });
        {
            let mut started = blocker_started.0.lock().unwrap();
            while !*started {
                started = blocker_started.1.wait(started).unwrap();
            }
        }

        let (_host_tx, host_rx) = watch::channel(false);
        let state = Arc::new(SubscriptionState::new(
            HistoryQuery::default(),
            host_rx.clone(),
        ));
        let snapshot_rx = state.snapshot_tx.subscribe();
        assert!(state.try_publish(
            1,
            0,
            HistoryPageResult {
                items: Vec::new(),
                next_cursor: None,
            }
        ));

        let sentinel = Arc::new(());
        let weak_sentinel = Arc::downgrade(&sentinel);
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, Some(sentinel)));
        let delivery = runtime.spawn(run_delivery(
            state.clone(),
            listener.clone(),
            snapshot_rx,
            host_rx,
        ));

        // Give `run_delivery` time to queue its `spawn_blocking` job behind `blocker`.
        std::thread::sleep(Duration::from_millis(40));
        state.cancel();
        runtime.block_on(delivery).unwrap();

        // Drop our local strong ref and record whether the listener was released *immediately*
        // while the single blocking worker is STILL occupied (the queued closure holds only a
        // `Weak`). Always release and join `blocker` before asserting so a failing assertion never
        // leaves the runtime hanging on the blocked worker thread.
        let calls = listener.count();
        drop(listener);
        let released_while_blocked = weak_sentinel.upgrade().is_none();

        // Release the blocking thread so the queued job runs and exits early.
        {
            let mut release = release_blocker.0.lock().unwrap();
            *release = true;
            release_blocker.1.notify_all();
        }
        runtime.block_on(blocker).unwrap();

        assert!(
            released_while_blocked,
            "queued blocking closure must not retain a strong listener reference after cancel"
        );
        assert_eq!(
            calls, 0,
            "cancelled queued callback must not invoke listener"
        );
    }

    /// Regression for P2: if snapshot A is published before delivery starts (or while queued) and
    /// the query is replaced by query B with the same generation, delivery must skip superseded A
    /// and deliver only B.
    #[test]
    fn superseded_snapshot_in_watch_is_skipped_after_same_generation_replacement() {
        let (_host_tx, host_rx) = watch::channel(false);
        let state = Arc::new(SubscriptionState::new(
            HistoryQuery {
                generation: 5,
                search_text: "alpha".into(),
                ..Default::default()
            },
            host_rx.clone(),
        ));
        let snapshot_rx = state.snapshot_tx.subscribe();

        // Publish snapshot A (request_id = 1, generation = 5) before delivery starts.
        assert!(state.try_publish(
            1,
            5,
            HistoryPageResult {
                items: vec![PasteCardViewModel {
                    id: 1,
                    created_at_ms: 100,
                    kind: crate::model::PasteKind::Text,
                    preview: "alpha".into(),
                    title: None,
                    source_app: None,
                    source_icon_path: None,
                    thumbnail_path: None,
                    color_argb: None,
                    file_count: None,
                    char_count: Some(5),
                    url_title: None,
                    url_raw: None,
                    primary_file_name: None,
                    primary_file_path: None,
                    external_folder_name: None,
                    is_ref_files: false,
                    image_width: None,
                    image_height: None,
                    rich_background_argb: None,
                    rich_preview_html: None,
                    rich_preview_rtf: None,
                    size_bytes: 5,
                    favorite: false,
                    is_remote: false,
                    is_loading: false,
                    cloud_original_pending: false,
                }],
                next_cursor: None,
            }
        ));

        // Replace with query B using the SAME generation (5) -> advances request_id to 2.
        state.set_query(HistoryQuery {
            generation: 5,
            search_text: "beta".into(),
            ..Default::default()
        });

        // Start delivery BEFORE B publishes: A must be skipped, not delivered.
        let runtime = Runtime::new().unwrap();
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));
        let delivery = runtime.spawn(run_delivery(
            state.clone(),
            listener.clone(),
            snapshot_rx,
            host_rx,
        ));

        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(
            listener.count(),
            0,
            "superseded snapshot A must not be delivered after query B was accepted"
        );

        // Now publish snapshot B (request_id = 2, generation = 5) and verify only B arrives.
        assert!(state.try_publish(
            2,
            5,
            HistoryPageResult {
                items: vec![PasteCardViewModel {
                    id: 2,
                    created_at_ms: 200,
                    kind: crate::model::PasteKind::Text,
                    preview: "beta".into(),
                    title: None,
                    source_app: None,
                    source_icon_path: None,
                    thumbnail_path: None,
                    color_argb: None,
                    file_count: None,
                    char_count: Some(4),
                    url_title: None,
                    url_raw: None,
                    primary_file_name: None,
                    primary_file_path: None,
                    external_folder_name: None,
                    is_ref_files: false,
                    image_width: None,
                    image_height: None,
                    rich_background_argb: None,
                    rich_preview_html: None,
                    rich_preview_rtf: None,
                    size_bytes: 4,
                    favorite: false,
                    is_remote: false,
                    is_loading: false,
                    cloud_original_pending: false,
                }],
                next_cursor: None,
            }
        ));

        let snaps = listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].query_generation, 5);
        assert_eq!(snaps[0].items.len(), 1);
        assert_eq!(snaps[0].items[0].preview, "beta");

        state.cancel();
        runtime.block_on(delivery).unwrap();
    }

    /// Regression for P3: a retained `SubscriptionHandle` must report `is_cancelled() == true`
    /// once the host shuts down.
    #[test]
    fn handle_reports_cancelled_after_host_shutdown() {
        let (_db, _dao, paste_service, _dir) = test_dao();
        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(paste_service, runtime.handle().clone());
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));

        let handle = service
            .subscribe(HistoryQuery::default(), listener)
            .unwrap();
        assert!(!handle.is_cancelled());

        service.shutdown();
        assert!(handle.is_cancelled());
    }

    /// Regression for P2: filtering by `PasteKind::Unknown` must match only rows with unrecognized
    /// stored type codes rather than falling back to matching all rows.
    #[test]
    fn unknown_kind_filter_matches_unrecognized_types_stably() {
        let (db, dao, paste_service, _dir) = test_dao();
        let text_id = insert_text(&dao, "known text", 1_000);
        // Insert a row with an unrecognized future pasteType code (99).
        db.connection()
            .execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteCollection, pasteType, \
                 size, hash, createTime, pasteSearchContent, pasteState, remote, pasteUuid) \
                 VALUES ('local-app', 0, '', 99, 10, 'unk', 2000, 'future row', 1, 0, 'uuid-unknown-kind')",
                [],
            )
            .unwrap();
        let unknown_id = db.connection().last_insert_rowid();

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(paste_service, runtime.handle().clone());

        let unknown_only = service
            .query_page(HistoryQuery {
                generation: 1,
                kind_filter: vec![crate::model::PasteKind::Unknown],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(unknown_only.items.len(), 1);
        assert_eq!(unknown_only.items[0].id, unknown_id);
        assert_eq!(unknown_only.items[0].kind, crate::model::PasteKind::Unknown);

        let text_and_unknown = service
            .query_page(HistoryQuery {
                generation: 2,
                kind_filter: vec![
                    crate::model::PasteKind::Text,
                    crate::model::PasteKind::Unknown,
                ],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(text_and_unknown.items.len(), 2);
        assert_eq!(text_and_unknown.items[0].id, unknown_id);
        assert_eq!(text_and_unknown.items[1].id, text_id);

        service.shutdown();
    }
}
