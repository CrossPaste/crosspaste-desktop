use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crosspaste_app::app_lock::AppLock;
use crosspaste_app::bootstrap::Bootstrap;
use crosspaste_app::config::AppConfig;
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_platform::pasteboard::{
    ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource, Representation,
};
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_status};

use super::*;
use crate::model::MIN_SEARCH_WINDOW_HEIGHT;
use crate::*;

impl AppHost {
    fn schedule_cut_deletion(&self, paste_id: i64, delay_ms: i64) -> Result<(), UiError> {
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        paste_service.schedule_cut(paste_id, delay_ms, &runtime)?;
        Ok(())
    }

    fn paste_and_task_daos(
        &self,
    ) -> Result<(Arc<crosspaste_storage::paste::SqlPasteDao>, Arc<SqlTaskDao>), UiError> {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok((
            app.paste_dao().clone(),
            Arc::new(SqlTaskDao::new(app.database().clone())),
        ))
    }
}

#[derive(Default)]
struct IsolatedTestPasteboard {
    state: Mutex<(i64, Option<PasteboardContents>)>,
    reject_writes: std::sync::atomic::AtomicBool,
}

impl IsolatedTestPasteboard {
    fn last_written(&self) -> Option<PasteboardContents> {
        self.state.lock().unwrap().1.clone()
    }

    fn set_reject_writes(&self, reject: bool) {
        self.reject_writes
            .store(reject, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Pasteboard for IsolatedTestPasteboard {
    fn change_count(&self) -> i64 {
        self.state.lock().unwrap().0
    }

    fn change(&self, known: i64) -> PasteboardChange {
        let count = self.change_count();
        PasteboardChange {
            change_count: count,
            remote: RemoteSource::Local,
            from_crosspaste: count != known,
            concealed: false,
            types: Vec::new(),
        }
    }

    fn read(&self) -> Option<PasteboardContents> {
        self.state.lock().unwrap().1.clone()
    }

    fn active_app(&self) -> Option<ActiveApp> {
        None
    }

    fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
        if self.reject_writes.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let mut state = self.state.lock().unwrap();
        state.0 += 1;
        state.1 = Some(contents.clone());
        Some(state.0)
    }
}

fn test_host_config(port: u16) -> AppConfig {
    let mut cfg = AppConfig::default();
    cfg.sync.port = port;
    cfg.sync.enable_discovery = false;
    cfg.pasteboard.listening = false;
    cfg.general.enable_auto_start_up = false;
    cfg
}

fn single_instance_for(dir: &Path, port: u16) -> SingleInstanceBootstrap {
    single_instance_for_launch(dir, port, false)
}

fn single_instance_for_launch(
    dir: &Path,
    port: u16,
    first_launch: bool,
) -> SingleInstanceBootstrap {
    let mut app_lock = AppLock::new(dir);
    let state = app_lock.acquire_lock();
    assert!(state.acquired_lock, "expected to acquire test app.lock");
    let bootstrap = Bootstrap {
        user_dir: dir.to_path_buf(),
        data_dir: dir.to_path_buf(),
        app_instance_id: "ui-core-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: test_host_config(port),
        state: crosspaste_app::state::AppState::default(),
    };
    SingleInstanceBootstrap::from_parts(bootstrap, app_lock, first_launch)
}

fn start_test_host(dir: &Path, port: u16) -> AppHost {
    start_test_host_with_pasteboard(dir, port, Arc::new(IsolatedTestPasteboard::default()))
}

fn start_test_host_with_pasteboard(
    dir: &Path,
    port: u16,
    pasteboard: Arc<dyn Pasteboard>,
) -> AppHost {
    AppHost::start_with_single_instance(
        single_instance_for(dir, port),
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: Some(pasteboard),
            allow_storage_migration: !cfg!(debug_assertions),
            init_logging: false,
        },
    )
    .expect("test AppHost should start")
}

#[test]
fn app_host_starts_queries_and_shuts_down_releasing_subscriptions_and_lock() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    assert!(host.is_running());
    assert_eq!(host.app_instance_id(), "ui-core-test");
    assert!(matches!(host.sync_status(), SyncStatus::Running { port } if port != 0));

    // Insert a paste directly through the underlying DAO and verify query_history_page sees it.
    let paste_id = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 12345,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "hello from ui-core".into(),
                None,
            ))),
            ..Default::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    };

    let page = host
        .query_history_page(HistoryQuery {
            generation: 1,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, paste_id);
    assert_eq!(page.items[0].preview, "hello from ui-core");

    // Keep a subscription alive across shutdown and verify shutdown releases its listener.
    struct NoopListener(Mutex<usize>, Condvar);
    impl HistoryListener for NoopListener {
        fn on_snapshot(&self, _snapshot: HistorySnapshot) {
            let mut count = self.0.lock().unwrap();
            *count += 1;
            self.1.notify_all();
        }
    }
    let listener = Arc::new(NoopListener(Mutex::new(0), Condvar::new()));
    let weak_listener = Arc::downgrade(&listener);
    let _handle = host
        .subscribe_history(HistoryQuery::default(), listener.clone())
        .unwrap();
    {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut count = listener.0.lock().unwrap();
        while *count == 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero());
            count = listener.1.wait_timeout(count, remaining).unwrap().0;
        }
    }
    drop(listener);

    host.shutdown();
    host.shutdown();
    assert!(!host.is_running());
    assert!(
        weak_listener.upgrade().is_none(),
        "AppHost::shutdown must cancel and release active subscription listeners"
    );
    assert!(matches!(
        host.query_history_page(HistoryQuery::default()),
        Err(UiError::HostStopped)
    ));

    // app.lock is released after shutdown.
    let mut next_lock = AppLock::new(dir.path());
    assert!(next_lock.acquire_lock().acquired_lock);
}

#[test]
fn copy_paste_returns_not_found_for_missing_id() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    let err = host
        .paste_selected(999_999, PasteWriteMode::Default)
        .unwrap_err();
    assert_eq!(err, UiError::PasteNotFound { paste_id: 999_999 });
    host.shutdown();
}

#[test]
fn detail_tags_filtering_and_delete_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    assert_eq!(host.search_window_height(), 332);

    let (p1, p2) = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let paste1 = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 1000,
            source: Some("Notes".into()),
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "first full text payload".into(),
                None,
            ))),
            ..Default::default()
        };
        let paste2 = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 2000,
            source: Some("Terminal".into()),
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "second item".into(),
                None,
            ))),
            ..Default::default()
        };
        (
            dao.create_paste_data(&paste1, Some(paste_state::LOADED))
                .unwrap(),
            dao.create_paste_data(&paste2, Some(paste_state::LOADED))
                .unwrap(),
        )
    };

    let tag = host.create_tag("Work".into(), 0xFF3366FF).unwrap();
    assert_eq!(tag.name, "Work");
    assert_eq!(host.list_tags().unwrap().len(), 1);

    let linked = host.toggle_paste_tag(p1, tag.id).unwrap();
    assert_eq!(linked, vec![tag.id]);

    let filtered = host
        .query_history_page(HistoryQuery {
            generation: 1,
            tag_id: Some(tag.id),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(filtered.items.len(), 1);
    assert_eq!(filtered.items[0].id, p1);
    assert_eq!(filtered.items[0].char_count, Some(23));

    let detail = host.get_paste_detail(p1).unwrap();
    assert_eq!(detail.full_text.as_deref(), Some("first full text payload"));
    assert_eq!(detail.tag_ids, vec![tag.id]);

    host.rename_tag(tag.id, "Pinned".into()).unwrap();
    assert_eq!(host.list_tags().unwrap()[0].name, "Pinned");

    // Blank tag names are rejected without deleting the tag.
    assert!(matches!(
        host.rename_tag(tag.id, "   ".into()),
        Err(UiError::InvalidInput(_))
    ));
    assert!(matches!(
        host.create_tag("  ".into(), 0),
        Err(UiError::InvalidInput(_))
    ));
    assert_eq!(host.list_tags().unwrap()[0].name, "Pinned");

    host.delete_paste(p2).unwrap();
    // Toggling a tag on a deleted paste returns PasteNotFound and inserts no link.
    assert_eq!(
        host.toggle_paste_tag(p2, tag.id),
        Err(UiError::PasteNotFound { paste_id: p2 })
    );
    assert!(host.get_paste_tags(p2).unwrap().is_empty());

    let remaining = host
        .query_history_page(HistoryQuery {
            generation: 2,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(remaining.items.len(), 1);
    assert_eq!(remaining.items[0].id, p1);

    host.delete_tag(tag.id).unwrap();
    assert!(host.list_tags().unwrap().is_empty());
    assert!(host.get_paste_tags(p1).unwrap().is_empty());

    // Toggling a deleted tag returns TagNotFound and does not insert an orphaned link.
    assert_eq!(
        host.toggle_paste_tag(p1, tag.id),
        Err(UiError::TagNotFound { tag_id: tag.id })
    );
    assert!(host.get_paste_tags(p1).unwrap().is_empty());

    host.shutdown();
}

#[test]
fn negative_search_window_height_clamps_to_minimum() {
    let dir = tempfile::tempdir().unwrap();
    let mut app_lock = AppLock::new(dir.path());
    let state = app_lock.acquire_lock();
    assert!(state.acquired_lock);
    let mut config = test_host_config(0);
    config.desktop.search_window_height = -1;
    let bootstrap = Bootstrap {
        user_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
        app_instance_id: "ui-core-height-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config,
        state: crosspaste_app::state::AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch);
    let host = AppHost::start_with_single_instance(
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
            allow_storage_migration: !cfg!(debug_assertions),
            init_logging: false,
        },
    )
    .unwrap();
    assert_eq!(host.search_window_height(), MIN_SEARCH_WINDOW_HEIGHT);
    host.shutdown();
}

#[test]
fn update_paste_title_cancel_cut_and_connected_devices_work() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let paste_id = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 5000,
            source: Some("Safari".into()),
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "body text".into(),
                None,
            ))),
            ..Default::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    };

    assert!(matches!(
        host.update_paste_title(paste_id, "   ".into()),
        Err(UiError::InvalidInput(_))
    ));

    host.update_paste_title(paste_id, "Release Notes".into())
        .unwrap();
    for term in ["Safari", "Release", "body"] {
        let found = host
            .query_history_page(HistoryQuery {
                generation: 1,
                search_text: term.into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            found.items.len(),
            1,
            "expected renamed paste to match search term `{term}`"
        );
        assert_eq!(found.items[0].title.as_deref(), Some("Release Notes"));
    }

    // Schedule cut deletion and cancel it before expiry -> row restored & task invalidated.
    host.schedule_cut_deletion(paste_id, 5_000).unwrap();
    let after_cut = host
        .query_history_page(HistoryQuery {
            generation: 2,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(after_cut.items.is_empty());

    host.cancel_cut(paste_id).unwrap();
    let after_cancel = host
        .query_history_page(HistoryQuery {
            generation: 3,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(after_cancel.items.len(), 1);
    assert_eq!(after_cancel.items[0].id, paste_id);
    {
        let (_, task_dao) = host.paste_and_task_daos().unwrap();
        assert!(
            task_dao
                .get_preparing_delayed_delete_tasks()
                .unwrap()
                .is_empty(),
            "cancel_cut must invalidate preparing delayed-delete tasks"
        );
    }

    // Let a short delayed-delete cut expire and verify managed file & row are physically deleted.
    let (file_paste_id, managed_file_path) = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let paths = dao.user_data_path_provider();

        let mut tree = indexmap::IndexMap::new();
        tree.insert(
            "sample.txt".into(),
            crosspaste_core::paste::FileInfoTree::File {
                size: 5,
                hash: "h".into(),
            },
        );
        let mut paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::FILE.code,
            create_time: 6000,
            ..Default::default()
        };
        let id = dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        paste.id = id;
        let rel_path = crosspaste_storage::path::create_paste_relative_path(
            &paste.paste_coordinate(),
            "sample.txt",
        );
        let full_path = paths
            .resolve(crosspaste_storage::path::AppFileType::File)
            .join(&rel_path);
        std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
        std::fs::write(&full_path, b"hello").unwrap();
        paste.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![rel_path],
            tree,
            None,
        )));
        dao.update_file_path(&paste).unwrap();
        (id, full_path)
    };
    assert!(managed_file_path.exists());
    host.schedule_cut_deletion(file_paste_id, 50).unwrap();

    {
        let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let file_removed = !managed_file_path.exists();
            let row_removed = paste_dao
                .get_delete_paste_data(file_paste_id)
                .unwrap()
                .is_none();
            let tasks_cleared = task_dao
                .get_preparing_delayed_delete_tasks()
                .unwrap()
                .is_empty();
            if file_removed && row_removed && tasks_cleared {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !managed_file_path.exists(),
            "expired cut must physically delete managed file"
        );
        assert!(
            paste_dao
                .get_delete_paste_data(file_paste_id)
                .unwrap()
                .is_none(),
            "expired cut must physically delete paste row"
        );
        assert!(
            task_dao
                .get_preparing_delayed_delete_tasks()
                .unwrap()
                .is_empty(),
            "expired cut must clear preparing delayed-delete tasks"
        );
    }

    assert!(host.list_connected_devices().unwrap().is_empty());
    assert!(matches!(
        host.sync_paste_to_device(paste_id, "  ".into()),
        Err(UiError::InvalidInput(_))
    ));

    // Verify atomic race between cleanup claim and cancel_cut: once cleanup claims EXECUTING,
    // cancel_cut must fail and never restore the paste to LOADED.
    let race_paste_id = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 7000,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "race item".into(),
                None,
            ))),
            ..Default::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    };
    let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
    let race_tasks = paste_dao.cut_paste_data(race_paste_id, 60_000).unwrap();
    assert_eq!(race_tasks.len(), 1);
    // Product design: duplicate cut on the same item must not enqueue a second active task.
    assert!(
        paste_dao
            .cut_paste_data(race_paste_id, 60_000)
            .unwrap()
            .is_empty(),
        "duplicate cut_paste_data must be a no-op while an active cut task exists"
    );
    assert!(
        task_dao
            .claim_delayed_delete_task(race_tasks[0], race_paste_id)
            .unwrap()
    );
    // Even if a stray PREPARING task existed alongside an EXECUTING task, cancel_cut must
    // refuse to restore the paste while cleanup is executing.
    let _ = task_dao
        .create_task(
            Some(race_paste_id),
            crosspaste_storage::task::task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::DelayedDelete(
                crosspaste_storage::task::DelayedDeleteExtraInfo::new(now_epoch_millis() + 60_000),
            ),
        )
        .unwrap();
    assert_eq!(
        host.cancel_cut(race_paste_id),
        Err(UiError::PasteNotFound {
            paste_id: race_paste_id
        })
    );
    assert!(
        paste_dao
            .get_loaded_paste_data(race_paste_id)
            .unwrap()
            .is_none(),
        "claimed cut must never be restored to LOADED by late cancel_cut"
    );

    host.shutdown();
}

#[test]
fn current_devices_is_populated_before_subscribe_and_refresh_failure_notifies() {
    struct CollectingNotifications(Mutex<Vec<crate::notifications::UiNotification>>);
    impl NotificationListener for CollectingNotifications {
        fn on_notification(&self, notification: crate::notifications::UiNotification) {
            self.0.lock().unwrap().push(notification);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    // Before any `subscribe_devices` listener attaches, `current_devices()` must already
    // hold the initial computed snapshot (`revision >= 1`).
    let snapshot = host.current_devices().unwrap();
    assert!(
        snapshot.revision >= 1,
        "expected initial computed snapshot revision >= 1, got {}",
        snapshot.revision
    );
    assert!(snapshot.blocked_devices.is_empty());

    // `unblock_device` on a non-existent id returns false cleanly.
    assert!(!host.unblock_device("missing-device").unwrap());

    // Refreshing a missing/unreachable device must emit the localized failure toast.
    let collector = Arc::new(CollectingNotifications(Mutex::new(Vec::new())));
    let _sub = host.subscribe_notifications(collector.clone()).unwrap();
    let err = host.refresh_device("missing-peer");
    assert!(matches!(err, Err(UiError::SyncFailed(_))));

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if !collector.0.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let received = collector.0.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].message_type, NotificationMessageType::Error);

    host.shutdown();
}

#[test]
fn concurrent_unblock_device_preserves_both_removals() {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
    use crosspaste_core::platform::Platform;

    let make_info = |id: &str| SyncInfo {
        app_info: AppInfo {
            app_instance_id: id.into(),
            app_version: "3.0.0".into(),
            app_revision: "dev".into(),
            user_name: "user".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{id}"),
            device_name: format!("Device {id}"),
            platform: Platform {
                name: Platform::WINDOWS.into(),
                arch: "x86_64".into(),
                bit_mode: 64,
                version: "11".into(),
            },
            host_info_list: vec![HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.1.10".into(),
                last_seen: 0,
            }],
            port: 13129,
        },
    };

    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(start_test_host(dir.path(), 0));
    {
        let guard = host.service_host.read().unwrap();
        let config = guard.as_ref().unwrap().app().unwrap().config_manager();
        config
            .update(|cfg| {
                cfg.sync.blacklist = vec![make_info("peer-a").into(), make_info("peer-b").into()];
            })
            .unwrap();
    }

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let h1 = host.clone();
    let b1 = barrier.clone();
    let t1 = std::thread::spawn(move || {
        b1.wait();
        h1.unblock_device("peer-a").unwrap()
    });
    let h2 = host.clone();
    let b2 = barrier.clone();
    let t2 = std::thread::spawn(move || {
        b2.wait();
        h2.unblock_device("peer-b").unwrap()
    });

    assert!(t1.join().unwrap());
    assert!(t2.join().unwrap());

    let remaining = {
        let guard = host.service_host.read().unwrap();
        let config = guard.as_ref().unwrap().app().unwrap().config_manager();
        config.current().sync.blacklist
    };
    assert!(
        remaining.is_empty(),
        "concurrent unblock must not restore an already-removed entry: {remaining:?}"
    );

    host.shutdown();
}

#[test]
fn pairing_v3_acceptor_window_and_reject_flow_updates_devices_snapshot() {
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::pairing::{PairingV3InitiatorEngine, Spake2PakeProvider};

    use crate::devices::{PairingRole, PairingSessionState};

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let wait_for = |predicate: &dyn Fn(&DevicesSnapshot) -> bool| -> DevicesSnapshot {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let snap = host.current_devices().unwrap();
            if predicate(&snap) {
                return snap;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for devices snapshot condition; last={snap:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    // Initially the local acceptance window is closed and unlocked.
    let initial = host.current_devices().unwrap();
    assert_eq!(initial.acceptance_open_until, 0);
    assert!(!initial.acceptance_locked);

    // Local open opens the acceptance window and publishes `acceptance_open_until > 0`.
    host.pairing_v3_open_acceptance_window().unwrap();
    let opened = wait_for(&|s| s.acceptance_open_until > 0 && !s.acceptance_locked);
    assert!(opened.acceptance_open_until > 0);

    // Renew extends the open window without locking it.
    host.pairing_v3_renew_acceptance_window().unwrap();

    // Simulate an incoming mobile Pairing v3 intent against the local host.
    let mut engine = PairingV3InitiatorEngine::new(
        "mobile-phone".into(),
        Arc::new(SecureKeyPair::generate()),
        Arc::new(Spake2PakeProvider::new()),
    );
    let intent = engine
        .create_intent(host.app_instance_id(), "Pixel 9")
        .unwrap();
    {
        let guard = host.service_host.read().unwrap();
        let sh = guard.as_ref().unwrap();
        let runtime = sh.runtime_handle().unwrap();
        let pairing = sh.app().unwrap().pairing_protocol_v3_service().clone();
        let offer = runtime
            .block_on(pairing.handle_intent(&intent, "mobile-phone", Some("127.0.0.1")))
            .expect("acceptor should accept incoming intent while window is open");
        assert_eq!(offer.initiator_app_instance_id, "mobile-phone");
    }

    // The snapshot must surface the acceptor PIN session for TokenView.
    let with_pin = wait_for(&|s| {
        s.pairing_sessions.iter().any(|p| {
            p.role == PairingRole::Acceptor
                && p.state == PairingSessionState::PinAvailable
                && p.pin.as_deref().is_some_and(|pin| pin.len() == 6)
        })
    });
    let session = with_pin
        .pairing_sessions
        .iter()
        .find(|p| p.role == PairingRole::Acceptor)
        .unwrap();
    assert_eq!(session.peer_display_name, "Pixel 9");
    assert!(!session.peer_key_fingerprint_display.is_empty());

    // Rejecting the acceptor session transitions it to `Rejected`.
    assert!(host.pairing_v3_reject(&session.session_id).unwrap());
    wait_for(&|s| {
        s.pairing_sessions
            .iter()
            .any(|p| p.session_id == session.session_id && p.state == PairingSessionState::Rejected)
    });

    // Closing the acceptance window sets `acceptance_open_until` back to 0.
    host.pairing_v3_close_acceptance_window().unwrap();
    let closed = wait_for(&|s| s.acceptance_open_until == 0);
    assert_eq!(closed.acceptance_open_until, 0);

    host.shutdown();
}

#[test]
fn app_host_persists_shortcuts_validates_conflicts_and_handles_empty_paste_actions() {
    let dir = tempfile::tempdir().unwrap();
    let pasteboard = Arc::new(IsolatedTestPasteboard::default());
    let host = start_test_host_with_pasteboard(dir.path(), 0, pasteboard.clone());

    assert_eq!(host.shortcut_key_catalog().len(), 81);
    let initial = host.current_shortcuts().unwrap();
    assert_eq!(initial.revision, 1);
    assert_eq!(initial.bindings.len(), 11);

    // Update ToggleEncrypt and confirm it persists across host restarts.
    let result = host
        .update_shortcut(
            ShortcutAction::ToggleEncrypt,
            vec![
                crosspaste_app::shortcut_keys::VC_SHIFT,
                crosspaste_app::shortcut_keys::VC_META,
                crosspaste_app::shortcut_keys::VC_E,
            ],
        )
        .unwrap();
    assert!(matches!(result, ShortcutUpdateResult::Updated { .. }));

    // No pastes exist yet: all shortcut paste kinds return Ok(None) cleanly.
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
            .unwrap(),
        None
    );
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::PrimaryType)
            .unwrap(),
        None
    );
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::LocalLast)
            .unwrap(),
        None
    );
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::RemoteLast)
            .unwrap(),
        None
    );

    // Even when history contains a text paste, PlainText / PrimaryType must NOT fall back to
    // stale DB history when the live clipboard has no tracked capture/write (P1 #1).
    let (stale_text_id, url_only_id) = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let text_paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 10_000,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "stale history text".into(),
                None,
            ))),
            ..Default::default()
        };
        let text_id = dao
            .create_paste_data(&text_paste, Some(paste_state::LOADED))
            .unwrap();

        let url_paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::URL.code,
            create_time: 20_000,
            paste_appear_item: Some(PasteItem::Url(create::url(
                Vec::new(),
                "https://example.com",
                None,
            ))),
            ..Default::default()
        };
        let url_id = dao
            .create_paste_data(&url_paste, Some(paste_state::LOADED))
            .unwrap();
        (text_id, url_id)
    };
    assert_ne!(stale_text_id, url_only_id);
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
            .unwrap(),
        None
    );
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::PrimaryType)
            .unwrap(),
        None
    );

    // Writing the URL-only paste marks it as the active clipboard paste on the isolated
    // pasteboard, and PlainText must still return Ok(None) rather than writing a native URL
    // representation.
    host.copy_paste(url_only_id, PasteWriteMode::Default, false)
        .unwrap();
    let after_url_copy = pasteboard.last_written().unwrap();
    assert!(
        after_url_copy
            .representations
            .iter()
            .any(|r| matches!(r, Representation::Url(_)))
    );
    let count_before_plain = pasteboard.change_count();
    assert_eq!(
        host.prepare_shortcut_paste(ShortcutPasteKind::PlainText)
            .unwrap(),
        None
    );
    assert_eq!(pasteboard.change_count(), count_before_plain);

    // For an HTML paste with a plain-text companion item, PlainText writes ONLY text.
    let html_id = {
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let html_paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::HTML.code,
            create_time: 30_000,
            paste_appear_item: Some(PasteItem::Html(create::html(
                Vec::new(),
                "<b>bold</b>".into(),
                None,
            ))),
            paste_collection: PasteCollection {
                paste_items: vec![PasteItem::Text(create::text(
                    Vec::new(),
                    "bold".into(),
                    None,
                ))],
            },
            ..Default::default()
        };
        dao.create_paste_data(&html_paste, Some(paste_state::LOADED))
            .unwrap()
    };
    host.copy_paste(html_id, PasteWriteMode::Default, false)
        .unwrap();
    let plain_outcome = host
        .prepare_shortcut_paste(ShortcutPasteKind::PlainText)
        .unwrap()
        .expect("PlainText should write companion PasteItem::Text");
    assert_eq!(plain_outcome.paste_id, html_id);
    assert_eq!(
        pasteboard.last_written().unwrap().representations,
        vec![Representation::Text("bold".into())]
    );

    // For a primary `PasteItem::Text` carrying Office/WPS `nativeFormats`, normal/PrimaryType
    // paste keeps the native formats while PlainText strips them and writes ONLY plain text.
    let native_text_id = {
        use crosspaste_core::paste::native_formats::{
            MAX_NATIVE_FORMATS_TOTAL_BYTES, NativeFormatEntry, encode_native_formats, format_ids,
        };
        let guard = host.service_host.read().unwrap();
        let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
        let mut text_item = PasteItem::Text(create::text(Vec::new(), "Slide Title".into(), None));
        let encoded = encode_native_formats(
            &[NativeFormatEntry {
                id: format_ids::OFFICE_ART_TEXT.to_owned(),
                data: b"art-text-payload".to_vec(),
            }],
            MAX_NATIVE_FORMATS_TOTAL_BYTES,
        )
        .unwrap();
        text_item.set_native_formats(encoded);
        let native_text_paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 40_000,
            paste_appear_item: Some(text_item),
            ..Default::default()
        };
        dao.create_paste_data(&native_text_paste, Some(paste_state::LOADED))
            .unwrap()
    };
    host.copy_paste(native_text_id, PasteWriteMode::Default, false)
        .unwrap();
    assert!(
        !pasteboard
            .last_written()
            .unwrap()
            .native_flavors()
            .is_empty(),
        "default paste should preserve nativeFormats"
    );
    let plain_native_outcome = host
        .prepare_shortcut_paste(ShortcutPasteKind::PlainText)
        .unwrap()
        .expect("PlainText should write primary PasteItem::Text");
    assert_eq!(plain_native_outcome.paste_id, native_text_id);
    assert_eq!(
        pasteboard.last_written().unwrap().representations,
        vec![Representation::Text("Slide Title".into())]
    );
    host.prepare_shortcut_paste(ShortcutPasteKind::PrimaryType)
        .unwrap()
        .expect("PrimaryType should still preserve nativeFormats");
    assert!(
        !pasteboard
            .last_written()
            .unwrap()
            .native_flavors()
            .is_empty(),
        "PrimaryType paste should keep nativeFormats"
    );

    host.shutdown();

    // Reload in the same user_dir and verify `shortcut-keys.properties` persisted the change.
    let reloaded = start_test_host(dir.path(), 0);
    let snap = reloaded.current_shortcuts().unwrap();
    let toggle_encrypt = snap
        .bindings
        .iter()
        .find(|b| b.action == ShortcutAction::ToggleEncrypt)
        .unwrap();
    assert_eq!(
        toggle_encrypt
            .keys
            .iter()
            .map(|k| k.code)
            .collect::<Vec<_>>(),
        vec![
            crosspaste_app::shortcut_keys::VC_SHIFT,
            crosspaste_app::shortcut_keys::VC_META,
            crosspaste_app::shortcut_keys::VC_E,
        ]
    );
    reloaded.shutdown();
}

#[test]
fn concurrent_import_and_migration_preserves_all_reported_imported_records() {
    use std::sync::{Barrier, Condvar};

    let dir = tempfile::tempdir().unwrap();
    let export_src_dir = dir.path().join("src");
    let user_dir = dir.path().join("app");
    let target_dir = dir.path().join("migrated");
    std::fs::create_dir_all(&export_src_dir).unwrap();
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();

    // Build a 2-record `.data` archive from a temporary host.
    let archive_path = {
        let src_host = start_test_host(&export_src_dir, 0);
        {
            let guard = src_host.service_host.read().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            for (i, text) in ["first-record", "second-record"].into_iter().enumerate() {
                let paste = PasteData {
                    app_instance_id: "ui-core-test".into(),
                    paste_type: PasteType::TEXT.code,
                    create_time: 10_000 + i as i64 * 1_000,
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        Vec::new(),
                        text.into(),
                        None,
                    ))),
                    size: text.len() as i64,
                    hash: format!("h-{i}"),
                    paste_state: paste_state::LOADED,
                    ..Default::default()
                };
                dao.create_paste_data(&paste, Some(paste_state::LOADED))
                    .unwrap();
            }
        }
        let out_dir = dir.path().join("export-out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let ExportResult::Success { file_name, .. } = src_host
            .export_pastes(
                ExportRequest {
                    kinds: vec![crate::model::PasteKind::Text],
                    only_tagged: false,
                    max_file_size_mib: None,
                    export_dir: out_dir.to_string_lossy().into_owned(),
                },
                None,
            )
            .unwrap()
        else {
            panic!("expected export success");
        };
        src_host.shutdown();
        out_dir.join(file_name)
    };

    let single_for_migration = {
        let mut app_lock = AppLock::new(&user_dir);
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock);
        let data_dir = user_dir.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let bootstrap = Bootstrap {
            user_dir: user_dir.clone(),
            data_dir,
            app_instance_id: "ui-core-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: test_host_config(0),
            state: crosspaste_app::state::AppState::default(),
        };
        SingleInstanceBootstrap::from_parts(bootstrap, app_lock, false)
    };
    let host = Arc::new(
        AppHost::start_with_single_instance(
            single_for_migration,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                allow_storage_migration: true,
                init_logging: false,
            },
        )
        .expect("host with migration enabled should start"),
    );

    struct MidImportGate {
        mid_reached: Barrier,
        resume: (Mutex<bool>, Condvar),
        paused_once: std::sync::atomic::AtomicBool,
    }

    impl TransferProgressListener for MidImportGate {
        fn on_progress(&self, progress: f32) {
            if progress > 0.0
                && progress < 1.0
                && !self
                    .paused_once
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                self.mid_reached.wait();
                let (lock, cvar) = &self.resume;
                let mut ready = lock.lock().unwrap();
                while !*ready {
                    ready = cvar.wait(ready).unwrap();
                }
            }
        }
    }

    let gate = Arc::new(MidImportGate {
        mid_reached: Barrier::new(2),
        resume: (Mutex::new(false), Condvar::new()),
        paused_once: std::sync::atomic::AtomicBool::new(false),
    });

    let import_host = host.clone();
    let import_gate = gate.clone();
    let archive_str = archive_path.to_string_lossy().into_owned();
    let import_thread =
        std::thread::spawn(move || import_host.import_pastes(archive_str, Some(import_gate)));

    // Wait until the first record is imported and the import is paused mid-flight.
    gate.mid_reached.wait();

    let migrate_host = host.clone();
    let target_str = target_dir.to_string_lossy().into_owned();
    let migrate_thread =
        std::thread::spawn(move || migrate_host.migrate_storage_and_shutdown(target_str));

    // Give migration a moment to hit `storage_lifecycle_lock.write()` and block on import.
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !migrate_thread.is_finished(),
        "migration must wait for in-flight import before shutting down SQLite"
    );

    // Release the import so it imports record 2/2, then migration proceeds.
    {
        let (lock, cvar) = &gate.resume;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    let import_result = import_thread.join().unwrap().unwrap();
    assert_eq!(
        import_result,
        ImportResult::Completed {
            success_count: 2,
            total_count: 2,
        }
    );
    migrate_thread.join().unwrap().unwrap();

    // Target database MUST contain both imported records.
    let migrated_db = crosspaste_storage::Database::open(
        &target_dir.join("data").join(crosspaste_storage::DB_NAME),
    )
    .unwrap();
    let count: i64 = migrated_db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM PasteDataEntity WHERE pasteState = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn universal_clipboard_saves_one_time_hint_when_apple_peer_is_paired() {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
    use crosspaste_core::platform::Platform;

    struct UniversalClipboardTestPasteboard {
        state: Mutex<(i64, RemoteSource)>,
    }

    impl UniversalClipboardTestPasteboard {
        fn new() -> Self {
            Self {
                state: Mutex::new((0, RemoteSource::Local)),
            }
        }

        fn trigger_universal_clipboard(&self) {
            let mut state = self.state.lock().unwrap();
            state.0 += 1;
            state.1 = RemoteSource::UniversalClipboard;
        }
    }

    impl Pasteboard for UniversalClipboardTestPasteboard {
        fn change_count(&self) -> i64 {
            self.state.lock().unwrap().0
        }

        fn change(&self, _known: i64) -> PasteboardChange {
            let (count, remote) = *self.state.lock().unwrap();
            PasteboardChange {
                change_count: count,
                remote,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            None
        }

        fn active_app(&self) -> Option<ActiveApp> {
            None
        }

        fn write(&self, _contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            None
        }
    }

    struct ToastCollector(Mutex<Vec<crate::notifications::UiNotification>>);
    impl NotificationListener for ToastCollector {
        fn on_notification(&self, notification: crate::notifications::UiNotification) {
            self.0.lock().unwrap().push(notification);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let pasteboard = Arc::new(UniversalClipboardTestPasteboard::new());
    let mut app_lock = AppLock::new(dir.path());
    let lock_state = app_lock.acquire_lock();
    assert!(lock_state.acquired_lock);
    let mut uc_config = test_host_config(0);
    uc_config.pasteboard.listening = true;
    let bootstrap = Bootstrap {
        user_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
        app_instance_id: "ui-core-uc-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: uc_config,
        state: crosspaste_app::state::AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
    let host = AppHost::start_with_single_instance(
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: Some(pasteboard.clone()),
            allow_storage_migration: false,
            init_logging: false,
        },
    )
    .unwrap();

    let toasts = Arc::new(ToastCollector(Mutex::new(Vec::new())));
    let _toast_sub = host.subscribe_notifications(toasts.clone()).unwrap();

    // 1. Before any Apple peer is paired, Universal Clipboard should not persist a hint.
    pasteboard.trigger_universal_clipboard();
    std::thread::sleep(Duration::from_millis(350));
    assert!(host.load_saved_notifications().unwrap().entries.is_empty());
    assert!(toasts.0.lock().unwrap().is_empty());

    // 2. Add a paired iOS peer to SyncManager, then trigger Universal Clipboard.
    {
        let guard = host.service_host.read().unwrap();
        let sync_manager = guard.as_ref().unwrap().app().unwrap().sync_manager();
        let apple_info = SyncInfo {
            app_info: AppInfo {
                app_instance_id: "ios-peer-1".into(),
                app_version: "2.3.1".into(),
                app_revision: "1".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: "ios-dev-1".into(),
                device_name: "iPhone".into(),
                platform: Platform {
                    name: Platform::IPHONE.into(),
                    arch: "arm64".into(),
                    bit_mode: 64,
                    version: "18.0".into(),
                },
                host_info_list: vec![HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.20".into(),
                    last_seen: 0,
                }],
                port: 13129,
            },
        };
        sync_manager.trust_sync_info(&apple_info, None, None);
    }
    // Wait briefly for SyncManager to materialize the handler for the trusted iPhone peer.
    let handler_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < handler_deadline {
        let has_apple = {
            let guard = host.service_host.read().unwrap();
            guard
                .as_ref()
                .unwrap()
                .app()
                .unwrap()
                .sync_manager()
                .get_sync_handlers()
                .values()
                .any(|h| h.current_sync_runtime_info().platform.is_apple())
        };
        if has_apple {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    pasteboard.trigger_universal_clipboard();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut entries = Vec::new();
    while std::time::Instant::now() < deadline {
        entries = host.load_saved_notifications().unwrap().entries;
        if !entries.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].title_key,
        crate::notification_center::UNIVERSAL_CLIPBOARD_HINT_TITLE_KEY
    );
    assert!(entries[0].message.is_some());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(toasts.0.lock().unwrap().len(), 1);

    // 3. Clearing notifications keeps `deliveredOnceKeys`, so another Universal Clipboard
    //    event does not re-create the hint.
    let cleared = host.clear_saved_notifications().unwrap();
    assert!(cleared.entries.is_empty());
    pasteboard.trigger_universal_clipboard();
    std::thread::sleep(Duration::from_millis(350));
    assert!(host.load_saved_notifications().unwrap().entries.is_empty());

    host.shutdown();
}

#[test]
fn consume_dropped_content_records_paste_and_warns_when_oversized() {
    use crosspaste_app::app_lock::AppLock;
    use crosspaste_app::bootstrap::Bootstrap;
    use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

    struct ToastCollector(Mutex<Vec<crate::notifications::UiNotification>>);
    impl NotificationListener for ToastCollector {
        fn on_notification(&self, notification: crate::notifications::UiNotification) {
            self.0.lock().unwrap().push(notification);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut app_lock = AppLock::new(dir.path());
    let lock_state = app_lock.acquire_lock();
    assert!(lock_state.acquired_lock);
    let bootstrap = Bootstrap {
        user_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
        app_instance_id: "ui-core-drop-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: test_host_config(0),
        state: crosspaste_app::state::AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
    let host = AppHost::start_with_single_instance(
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: None,
            allow_storage_migration: false,
            init_logging: false,
        },
    )
    .unwrap();

    let toasts = Arc::new(ToastCollector(Mutex::new(Vec::new())));
    let _toast_sub = host.subscribe_notifications(toasts.clone()).unwrap();

    // Normal dropped text is stored and appears in history.
    let inserted = host
        .consume_dropped_content(DroppedPastePayload {
            source: Some("Finder".into()),
            text: Some("dropped hello world".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(inserted.is_some());
    let page = host.query_history_page(HistoryQuery::default()).unwrap();
    assert!(page.items.iter().any(|item| item.id == inserted.unwrap()));

    // Oversized non-file drop (above default 8 MiB limit) is discarded and emits the
    // localized `non_file_paste_discarded_too_large` warning notification.
    let oversized = "x".repeat(9 * 1024 * 1024);
    let discarded = host
        .consume_dropped_content(DroppedPastePayload {
            source: Some("Finder".into()),
            text: Some(oversized),
            ..Default::default()
        })
        .unwrap();
    assert!(discarded.is_none());

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut received_warning = false;
    while std::time::Instant::now() < deadline {
        if toasts
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.message_type == NotificationMessageType::Warning && !n.title.is_empty())
        {
            received_warning = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        received_warning,
        "expected Warning toast when every dropped non-file item exceeds maxNonFilePasteSize"
    );

    host.shutdown();
}

#[test]
fn mcp_server_settings_start_restart_preserve_on_busy_port_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut app_lock = AppLock::new(dir.path());
    let lock_state = app_lock.acquire_lock();
    assert!(lock_state.acquired_lock);
    let bootstrap = Bootstrap {
        user_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
        app_instance_id: "ui-core-mcp-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: test_host_config(0),
        state: crosspaste_app::state::AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);
    let host = AppHost::start_with_single_instance(
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: None,
            allow_storage_migration: false,
            init_logging: false,
        },
    )
    .unwrap();

    let initial = host.current_settings().unwrap();
    assert!(!initial.enable_mcp_server);
    assert_eq!(initial.mcp_server_port, crosspaste_app::mcp::DEFAULT_PORT);

    // Pick two free ephemeral ports >= 1024.
    let listener1 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port1 = listener1.local_addr().unwrap().port();
    drop(listener1);
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = occupied.local_addr().unwrap().port();

    // Enable MCP server on port1.
    let enabled = host
        .update_settings(SettingsPatch {
            enable_mcp_server: Some(true),
            mcp_server_port: Some(port1),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(enabled.enable_mcp_server);
    assert_eq!(enabled.mcp_server_port, port1);

    // Attempting to move to a busy port fails without changing persisted port or stopping port1.
    assert!(
        host.update_settings(SettingsPatch {
            mcp_server_port: Some(busy_port),
            ..SettingsPatch::default()
        })
        .is_err()
    );
    let after_failed = host.current_settings().unwrap();
    assert!(after_failed.enable_mcp_server);
    assert_eq!(after_failed.mcp_server_port, port1);
    {
        let guard = host.service_host.read().unwrap();
        let mcp = guard.as_ref().unwrap().app().unwrap().mcp_server();
        assert_eq!(mcp.port(), port1);
    }

    // Disable MCP server stops it cleanly.
    let disabled = host
        .update_settings(SettingsPatch {
            enable_mcp_server: Some(false),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(!disabled.enable_mcp_server);
    {
        let guard = host.service_host.read().unwrap();
        let mcp = guard.as_ref().unwrap().app().unwrap().mcp_server();
        assert!(!mcp.is_running());
    }

    drop(occupied);
    host.shutdown();
}

#[test]
fn concurrent_storage_statistics_and_migration_preserves_uncheckpointed_wal_records() {
    let dir = tempfile::tempdir().unwrap();
    let user_dir = dir.path().join("app");
    let target_dir = dir.path().join("migrated");
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();

    let single = {
        let mut app_lock = AppLock::new(&user_dir);
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock);
        let data_dir = user_dir.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let bootstrap = Bootstrap {
            user_dir: user_dir.clone(),
            data_dir,
            app_instance_id: "ui-core-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: test_host_config(0),
            state: crosspaste_app::state::AppState::default(),
        };
        SingleInstanceBootstrap::from_parts(bootstrap, app_lock, false)
    };
    let host = Arc::new(
        AppHost::start_with_single_instance(
            single,
            ServiceHostOptions {
                apply_launch_at_login: false,
                pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
                allow_storage_migration: true,
                init_logging: false,
            },
        )
        .expect("host with migration enabled should start"),
    );

    // Disable WAL autocheckpoint and commit a record so committed data stays in `-wal`.
    let db = {
        let guard = host.service_host.read().unwrap();
        let app = guard.as_ref().unwrap().app().unwrap();
        let db = app.database().clone();
        db.connection()
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        let text = "wal-only-committed-record";
        let paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 20_000,
            paste_appear_item: Some(PasteItem::Text(create::text(Vec::new(), text.into(), None))),
            size: text.len() as i64,
            hash: "h-wal-only".into(),
            paste_state: paste_state::LOADED,
            ..Default::default()
        };
        app.paste_dao()
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        db
    };

    let origin_wal = user_dir
        .join("data")
        .join(format!("{}-wal", crosspaste_storage::DB_NAME));
    assert!(
        origin_wal.exists() && std::fs::metadata(&origin_wal).unwrap().len() > 0,
        "committed record should live in uncheckpointed WAL file"
    );

    // Saturate the SQLite read-only pool so `get_storage_statistics` stays in flight while
    // holding `storage_lifecycle_lock.read()`.
    let read_locks: Vec<_> = (0..db.read_pool_capacity())
        .map(|_| db.read_connection().unwrap())
        .collect();

    let stats_host = host.clone();
    let stats_thread = std::thread::spawn(move || stats_host.get_storage_statistics(false));

    let lock_deadline = Instant::now() + Duration::from_secs(5);
    while host.storage_lifecycle_lock.try_write().is_ok() {
        assert!(
            Instant::now() < lock_deadline,
            "timed out waiting for in-flight get_storage_statistics to acquire storage_lifecycle_lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let migrate_host = host.clone();
    let migrate_target = target_dir.to_string_lossy().into_owned();
    let migrate_thread =
        std::thread::spawn(move || migrate_host.migrate_storage_and_shutdown(migrate_target));

    // Migration must remain blocked until the in-flight statistics query finishes and releases
    // its SQLite connection handle.
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        host.is_running(),
        "migration must not shut down SQLite while get_storage_statistics is in flight"
    );

    // Release the read-pool guards and the test's Arc<Database> before joining so only the
    // in-flight statistics query and AppHost own handles.
    drop(read_locks);
    drop(db);

    let stats = stats_thread
        .join()
        .unwrap()
        .expect("in-flight statistics query should complete cleanly before migration");
    assert_eq!(stats.paste_count, 1);

    migrate_thread
        .join()
        .unwrap()
        .expect("migration should succeed once in-flight statistics query releases SQLite");

    assert!(
        !user_dir.join("data").exists(),
        "origin data directory should be cleanly deleted after SQLite release"
    );

    let migrated_db = crosspaste_storage::Database::open(
        &target_dir.join("data").join(crosspaste_storage::DB_NAME),
    )
    .unwrap();
    let count: i64 = migrated_db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM PasteDataEntity WHERE hash = 'h-wal-only'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 1,
        "committed WAL record must be preserved in migrated target database"
    );
}

#[test]
fn first_launch_seeds_guide_cards_and_locale_switch_updates_them() {
    let dir = tempfile::tempdir().unwrap();
    let host = AppHost::start_with_single_instance(
        single_instance_for_launch(dir.path(), 0, true),
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: Some(Arc::new(IsolatedTestPasteboard::default())),
            allow_storage_migration: false,
            init_logging: false,
        },
    )
    .expect("first-launch AppHost should start");

    assert!(host.is_first_launch());

    // Ensure deterministic starting locale.
    host.set_locale("en").unwrap();
    let en_page = host
        .query_history_page(HistoryQuery {
            generation: 1,
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(en_page.items.len(), 6);
    assert_eq!(
        en_page.items[0].source_app.as_deref(),
        Some(crate::guide::CROSSPASTE_GUIDE)
    );
    assert!(en_page.items[0].preview.contains("Welcome to CrossPaste"));
    assert_eq!(
        en_page.items[5].url_raw.as_deref(),
        Some(crate::guide::GUIDE_GITHUB_URL)
    );

    // Edit guide card 0's body and guide card 1's title through real AppHost APIs:
    // switching language must preserve both edits while refreshing unmodified guide cards.
    let card0_id = en_page.items[0].id;
    let card1_id = en_page.items[1].id;
    let card1_en_preview = en_page.items[1].preview.clone();
    let edit_session = host.load_paste_for_edit(card0_id).unwrap();
    let edit_outcome = host
        .update_paste_text_content(
            card0_id,
            "My custom guide note".into(),
            edit_session.original_content_hash,
        )
        .unwrap();
    assert!(matches!(edit_outcome, PasteEditOutcome::Updated));
    host.update_paste_title(card1_id, "Pinned Guide Title".into())
        .unwrap();

    // Switching language updates unmodified guide cards in-place and preserves user edits.
    host.set_locale("zh").unwrap();
    let zh_page = host
        .query_history_page(HistoryQuery {
            generation: 2,
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(zh_page.items.len(), 6);
    assert_eq!(zh_page.items[0].preview, "My custom guide note");
    assert_eq!(
        zh_page.items[1].title.as_deref(),
        Some("Pinned Guide Title")
    );
    assert_eq!(zh_page.items[1].preview, card1_en_preview);
    assert!(zh_page.items[2].preview.contains("复制的内容都会自动记录"));
    assert_eq!(
        zh_page.items[5].url_raw.as_deref(),
        Some(crate::guide::GUIDE_GITHUB_URL)
    );

    host.shutdown();
}

#[test]
fn startup_installs_crosspaste_source_icon_and_supports_color_rtf_and_ocr_recording() {
    let dir = tempfile::tempdir().unwrap();
    let pasteboard = Arc::new(IsolatedTestPasteboard::default());
    let host = AppHost::start_with_single_instance(
        single_instance_for_launch(dir.path(), 0, false),
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: Some(pasteboard.clone()),
            allow_storage_migration: false,
            init_logging: false,
        },
    )
    .expect("AppHost should start");

    // 1. CrossPaste's own source icon is installed at startup (`icons/<appInstanceId>/CrossPaste.png`).
    let expected_icon = dir
        .path()
        .join("icons")
        .join("ui-core-test")
        .join("CrossPaste.png");
    assert!(
        expected_icon.is_file() && std::fs::metadata(&expected_icon).unwrap().len() > 0,
        "CrossPaste source icon should be installed at {}",
        expected_icon.display()
    );

    // 2. Recording OCR-extracted text creates a local paste attributed to CrossPaste whose card
    // resolves the installed `CrossPaste.png` source icon, and reports clipboard write outcome.
    assert_eq!(host.record_extracted_text("   ".into()).unwrap(), None);
    let ocr_outcome = host
        .record_extracted_text("Recognized line 1".into())
        .unwrap()
        .expect("non-empty OCR text should create a paste row");
    assert!(ocr_outcome.written_to_clipboard);
    let ocr_id = ocr_outcome.paste_id;
    let page = host
        .query_history_page(HistoryQuery {
            generation: 1,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    let ocr_card = page
        .items
        .iter()
        .find(|card| card.id == ocr_id)
        .expect("OCR card should appear in history");
    assert_eq!(
        ocr_card.source_app.as_deref(),
        Some(crosspaste_core::app_info::APP_NAME)
    );
    assert_eq!(
        ocr_card.source_icon_path.as_deref(),
        Some(expected_icon.to_string_lossy().as_ref())
    );

    // When the system clipboard rejects the write, history is still recorded but
    // `written_to_clipboard` accurately reports `false`.
    pasteboard.set_reject_writes(true);
    let failed_write = host
        .record_extracted_text("Recognized when clipboard fails".into())
        .unwrap()
        .expect("OCR text should still be recorded in history");
    assert!(!failed_write.written_to_clipboard);
    assert!(!failed_write.ready_to_paste);
    pasteboard.set_reject_writes(false);

    // 3. Seed a Color paste and an RTF paste, then verify `update_paste_color` and `prepare_rtf_temp_file`.
    let (color_id, rtf_id) = {
        let (paste_dao, _) = host.paste_and_task_daos().unwrap();
        let old_argb = 0xFF33_6699_u32 as i32;
        let color_item =
            PasteItem::Color(create::color(vec!["Unicode String".into()], old_argb, None));
        let color_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "ui-core-test".into(),
                    paste_type: PasteType::COLOR.code,
                    create_time: 30_000,
                    paste_appear_item: Some(color_item.clone()),
                    size: color_item.size(),
                    hash: color_item.hash().to_owned(),
                    paste_state: paste_state::LOADED,
                    ..Default::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        let rtf_body = r"{\rtf1\ansi Hello RTF}";
        let rtf_item = PasteItem::Rtf(create::rtf(vec!["text/rtf".into()], rtf_body.into(), None));
        let rtf_id = paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "ui-core-test".into(),
                    paste_type: PasteType::RTF.code,
                    create_time: 31_000,
                    paste_appear_item: Some(rtf_item.clone()),
                    size: rtf_item.size(),
                    hash: rtf_item.hash().to_owned(),
                    paste_state: paste_state::LOADED,
                    ..Default::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        (color_id, rtf_id)
    };

    let new_argb = 0xFFCC_5500_u32 as i32;
    assert_eq!(
        host.update_paste_color(color_id, new_argb, 0xFF33_6699_u32 as i32)
            .unwrap(),
        PasteEditOutcome::Updated
    );
    let detail = host.get_paste_detail(color_id).unwrap();
    assert_eq!(detail.color_argb, Some(new_argb));

    let rtf_path = host.prepare_rtf_temp_file(rtf_id).unwrap();
    assert!(rtf_path.ends_with(&format!("{rtf_id}.rtf")));
    assert_eq!(
        std::fs::read_to_string(&rtf_path).unwrap(),
        r"{\rtf1\ansi Hello RTF}"
    );

    // Editing the stored RTF content must refresh the exported temp file on the next open.
    let updated_rtf_body = r"{\rtf1\ansi Updated RTF Content}";
    {
        let (paste_dao, _) = host.paste_and_task_daos().unwrap();
        let snapshot = paste_dao
            .get_no_delete_paste_snapshot(rtf_id)
            .unwrap()
            .unwrap();
        let updated_item = PasteItem::Rtf(create::rtf(
            vec!["text/rtf".into()],
            updated_rtf_body.into(),
            None,
        ));
        let applied = paste_dao
            .update_paste_content_raw_json(
                &snapshot,
                &updated_item,
                &snapshot.raw_collection,
                "updated rtf content",
                0,
                &snapshot.paste.hash,
            )
            .unwrap();
        assert!(applied);
    }
    let refreshed_rtf_path = host.prepare_rtf_temp_file(rtf_id).unwrap();
    assert_eq!(refreshed_rtf_path, rtf_path);
    assert_eq!(
        std::fs::read_to_string(&refreshed_rtf_path).unwrap(),
        updated_rtf_body
    );

    // Physically deleting the paste removes its exported `<temp>/<id>.rtf` copy.
    {
        let (paste_dao, _) = host.paste_and_task_daos().unwrap();
        paste_dao.mark_delete_paste_data(rtf_id).unwrap();
        paste_dao.delete_paste_data(rtf_id).unwrap();
    }
    assert!(
        !std::path::Path::new(&rtf_path).exists(),
        "exported RTF temp file should be deleted when the paste is physically deleted"
    );

    host.shutdown();
}

#[test]
fn sync_progress_snapshot_and_subscription_track_transfers_and_release_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let initial = host.current_sync_progress().unwrap();
    assert!(initial.items.is_empty());

    struct ProgressCollector {
        snapshots: Mutex<Vec<SyncProgressSnapshot>>,
        notify: Condvar,
    }
    impl SyncProgressListener for ProgressCollector {
        fn on_snapshot(&self, snapshot: SyncProgressSnapshot) {
            let mut guard = self.snapshots.lock().unwrap();
            guard.push(snapshot);
            self.notify.notify_all();
        }
    }

    let listener = Arc::new(ProgressCollector {
        snapshots: Mutex::new(Vec::new()),
        notify: Condvar::new(),
    });
    let weak = Arc::downgrade(&listener);
    let _handle = host.subscribe_sync_progress(listener.clone()).unwrap();

    let progress_manager = {
        let guard = host.service_host.read().unwrap();
        guard
            .as_ref()
            .unwrap()
            .app()
            .unwrap()
            .sync_progress()
            .clone()
    };
    let transfer = progress_manager.start(55, 2);
    transfer.mark_step(0);

    {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut snaps = listener.snapshots.lock().unwrap();
        while !snaps.iter().any(|s| {
            s.items
                .iter()
                .any(|item| item.paste_id == 55 && (item.progress - 0.5).abs() < f32::EPSILON)
        }) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for 50% progress");
            snaps = listener.notify.wait_timeout(snaps, remaining).unwrap().0;
        }
    }

    assert_eq!(host.current_sync_progress().unwrap().items.len(), 1);
    drop(transfer);
    assert!(host.current_sync_progress().unwrap().items.is_empty());

    drop(listener);
    host.shutdown();
    let deadline = Instant::now() + Duration::from_secs(2);
    while weak.upgrade().is_some() {
        assert!(
            Instant::now() < deadline,
            "AppHost::shutdown must release sync progress listener"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        host.current_sync_progress(),
        Err(UiError::HostStopped)
    ));
}

#[test]
fn add_device_manually_suppresses_unreachable_toast_when_network_is_blocking() {
    use crate::network_profile::{NetworkDiagnosis, NetworkProfile};
    use crate::notifications::{NotificationListener, UiNotification};

    struct CaptureNotifications {
        items: Mutex<Vec<UiNotification>>,
    }
    impl NotificationListener for CaptureNotifications {
        fn on_notification(&self, notification: UiNotification) {
            self.items.lock().unwrap().push(notification);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let captured = Arc::new(CaptureNotifications {
        items: Mutex::new(Vec::new()),
    });
    let _notif_sub = host.subscribe_notifications(captured.clone()).unwrap();

    // Reserve an ephemeral localhost port and drop it so connecting immediately refuses.
    let unused_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };

    // Non-blocking network: unreachable manual add emits the generic error toast.
    assert_eq!(
        host.add_device_manually("127.0.0.1", unused_port).unwrap(),
        AddDeviceOutcome::Unreachable
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while captured.items.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(captured.items.lock().unwrap().len(), 1);
    captured.items.lock().unwrap().clear();

    // Blocking network: unreachable manual add suppresses the generic error toast because the
    // proactive banner inside AddDeviceDialog already explains the cause.
    host.network_profile_service()
        .unwrap()
        .set_diagnosis_for_test(NetworkDiagnosis {
            profile: NetworkProfile::Public,
            m_dns_allowed: Some(false),
        });
    assert!(host.current_network_profile().unwrap().is_likely_blocking);
    assert_eq!(
        host.add_device_manually("127.0.0.1", unused_port).unwrap(),
        AddDeviceOutcome::Unreachable
    );
    std::thread::sleep(Duration::from_millis(120));
    assert!(captured.items.lock().unwrap().is_empty());

    host.shutdown();
}

#[test]
fn startup_resumes_executing_delayed_delete_tasks_honoring_execute_after() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let (long_id, long_file, long_task_id, short_id, short_file) = {
        let (paste_dao, task_dao) = host.paste_and_task_daos().unwrap();
        let paths = paste_dao.user_data_path_provider();
        let now = crosspaste_core::time::now_epoch_millis();

        let seed_executing_cut = |name: &str, execute_after: i64| {
            let mut paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::FILE.code,
                create_time: now - 1_000,
                ..Default::default()
            };
            let id = paste_dao
                .create_paste_data(&paste, Some(paste_state::DELETED))
                .unwrap();
            paste.id = id;
            let rel_path = crosspaste_storage::path::create_paste_relative_path(
                &paste.paste_coordinate(),
                name,
            );
            let full_path = paths
                .resolve(crosspaste_storage::path::AppFileType::File)
                .join(&rel_path);
            std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
            std::fs::write(&full_path, b"cut-data").unwrap();
            paste.paste_appear_item = Some(PasteItem::Files(create::files(
                Vec::new(),
                None,
                vec![rel_path],
                indexmap::IndexMap::new(),
                None,
            )));
            paste_dao.update_file_path(&paste).unwrap();

            // Simulate Kotlin's DelayedDeletePasteTaskExecutor persisting status = EXECUTING
            // before sleeping until executeAfter.
            let task_id = task_dao
                .create_task(
                    Some(id),
                    crosspaste_storage::task::task_type::DELAYED_DELETE_PASTE_TASK,
                    &PasteTaskExtraInfo::DelayedDelete(
                        crosspaste_storage::task::DelayedDeleteExtraInfo::new(execute_after),
                    ),
                )
                .unwrap();
            task_dao.executing_task(task_id).unwrap();
            (id, full_path, task_id)
        };

        let (long_id, long_file, long_task_id) = seed_executing_cut("long-cut.txt", now + 60_000);
        let (short_id, short_file, _) = seed_executing_cut("short-cut.txt", now + 250);
        (long_id, long_file, long_task_id, short_id, short_file)
    };

    host.shutdown();

    // Restart AppHost on the same directory to trigger full startup reconciliation + resume.
    let restarted = start_test_host(dir.path(), 0);

    // Wait until the short EXECUTING cut expires and both file and DB row are physically reclaimed.
    {
        let (paste_dao, _) = restarted.paste_and_task_daos().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let file_removed = !short_file.exists();
            let row_removed = paste_dao.get_delete_paste_data(short_id).unwrap().is_none();
            if file_removed && row_removed {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(
        !short_file.exists(),
        "short EXECUTING delayed delete must delete once execute_after elapses"
    );

    // Give CleanScheduler & any 0ms background tasks plenty of extra margin, then verify the
    // 60s EXECUTING cut was NOT prematurely deleted.
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        long_file.exists(),
        "unexpired EXECUTING delayed delete must keep its managed file until execute_after"
    );
    {
        let (paste_dao, task_dao) = restarted.paste_and_task_daos().unwrap();
        assert!(paste_dao.get_delete_paste_data(short_id).unwrap().is_none());
        assert!(paste_dao.get_delete_paste_data(long_id).unwrap().is_some());
        let long_task = task_dao.get_task(long_task_id).unwrap().unwrap();
        assert_eq!(long_task.status, task_status::EXECUTING);
    }

    restarted.shutdown();
}

#[test]
fn add_device_manually_rejects_self_device() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    let own_port = host.current_devices().unwrap().local_device.port;
    assert_ne!(own_port, 0);

    let err = host
        .add_device_manually("127.0.0.1", own_port)
        .expect_err("adding local device manually must be rejected");
    assert!(matches!(err, UiError::InvalidInput(_)));

    let snap = host.current_devices().unwrap();
    assert!(snap.online_devices.is_empty());
    assert!(snap.offline_devices.is_empty());

    host.shutdown();
}

#[test]
fn release_idle_memory_is_non_blocking_debounced_and_safe_after_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    // Grab the SQLite connection mutex so `PRAGMA shrink_memory` cannot finish until released,
    // proving `release_idle_memory` dispatches asynchronously and never blocks the caller.
    let (db, runtime) = {
        let guard = host.service_host.read().unwrap();
        let service = guard.as_ref().unwrap();
        (
            service.app().unwrap().database().clone(),
            service.runtime_handle().unwrap().clone(),
        )
    };
    let conn_guard = db.connection();
    let after_first = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let after_first_flag = after_first.clone();

    let started = Instant::now();
    let first_handle = host
        .release_idle_memory_at(0, move || {
            after_first_flag.store(true, Ordering::SeqCst);
        })
        .expect("first idle memory reclaim must dispatch");
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "release_idle_memory must not block on SQLite connection lock"
    );

    // Give the blocking worker a moment to block on the SQLite connection lock and verify the
    // post-shrink callback does not run until `PRAGMA shrink_memory` completes.
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        !after_first.load(Ordering::SeqCst),
        "post-shrink callback must wait until SQLite shrink_memory finishes"
    );

    // Calls within the 3s cooldown window are debounced and do not invoke their callback.
    let debounced_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let debounced_flag = debounced_ran.clone();
    assert!(
        host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS - 1, move || {
            debounced_flag.store(true, Ordering::SeqCst);
        })
        .is_none(),
        "repeat call inside cooldown must be debounced"
    );
    assert!(!debounced_ran.load(Ordering::SeqCst));
    // Calling the public method immediately after is also safely debounced.
    host.release_idle_memory();

    drop(conn_guard);
    runtime
        .block_on(first_handle)
        .expect("background shrink_memory task should finish cleanly");
    assert!(
        after_first.load(Ordering::SeqCst),
        "post-shrink callback must run once SQLite shrink_memory finishes"
    );

    // Once the cooldown elapses, another shrink is dispatched.
    let after_second = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let after_second_flag = after_second.clone();
    let second_handle = host
        .release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS, move || {
            after_second_flag.store(true, Ordering::SeqCst);
        })
        .expect("call after cooldown must dispatch again");
    runtime
        .block_on(second_handle)
        .expect("second shrink_memory task should finish cleanly");
    assert!(after_second.load(Ordering::SeqCst));

    // While shutdown/migration holds the write lock, reclaim returns immediately as a no-op
    // without blocking or updating the debounce timestamp.
    {
        let _write_guard = host.service_host.write().unwrap();
        assert!(
            host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS * 2, || {})
                .is_none(),
            "call while service_host write lock is held must return immediately"
        );
    }

    // Shutdown makes subsequent calls safe no-ops without running the callback.
    host.shutdown();
    let after_shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let after_shutdown_flag = after_shutdown.clone();
    assert!(
        host.release_idle_memory_at(IDLE_MEMORY_RECLAIM_COOLDOWN_MS * 3, move || {
            after_shutdown_flag.store(true, Ordering::SeqCst);
        })
        .is_none(),
        "call after shutdown must be a safe no-op"
    );
    assert!(!after_shutdown.load(Ordering::SeqCst));
    assert!(!host.release_idle_memory_with_callback(|| {}));
    host.release_idle_memory();
}

#[test]
fn legacy_transport_flag_tracks_connect_state_and_live_v4_pin_upgrade() {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_storage::sync::ConnectInfo;

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    let wait_for = |predicate: &dyn Fn(&DevicesSnapshot) -> bool| -> DevicesSnapshot {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let snap = host.current_devices().unwrap();
            if predicate(&snap) {
                return snap;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for devices snapshot condition; last={snap:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let make_sync_info = |id: &str| SyncInfo {
        app_info: AppInfo {
            app_instance_id: id.into(),
            app_version: "3.0.0".into(),
            app_revision: "dev".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: format!("dev-{id}"),
            device_name: format!("Peer {id}"),
            platform: Platform {
                name: Platform::MACOS.into(),
                arch: "aarch64".into(),
                bit_mode: 64,
                version: "15.0".into(),
            },
            host_info_list: vec![HostInfo {
                host_address: "127.0.0.1".into(),
                network_prefix_length: 8,
                last_seen: 0,
            }],
            port: 13129,
        },
    };

    let peer_keys = SecureKeyPair::generate();
    let online_info = make_sync_info("legacy-online");
    let offline_info = make_sync_info("legacy-offline");
    let connect_info = ConnectInfo {
        host_address: "127.0.0.1".into(),
        network_prefix_length: 8,
    };
    {
        let guard = host.service_host.read().unwrap();
        let app = guard.as_ref().unwrap().app().unwrap();
        let dao = app.sync_runtime_info_dao();
        let store = app.secure_store();
        store
            .save_crypt_public_key("legacy-online", &peer_keys.crypt_public_key_bytes())
            .unwrap();
        store
            .save_crypt_public_key("legacy-offline", &peer_keys.crypt_public_key_bytes())
            .unwrap();
        // Insert both disconnected first so SyncManager creates their handlers cleanly,
        // then transition `legacy-online` to Connected.
        dao.insert_or_update_sync_info(&online_info, None).unwrap();
        dao.insert_or_update_sync_info(&offline_info, None).unwrap();
    }
    wait_for(&|s| {
        s.offline_devices
            .iter()
            .any(|d| d.app_instance_id == "legacy-online")
            && s.offline_devices
                .iter()
                .any(|d| d.app_instance_id == "legacy-offline")
    });
    {
        let guard = host.service_host.read().unwrap();
        let app = guard.as_ref().unwrap().app().unwrap();
        // Cancel the handler's background probe loop so an unreachable test port does not
        // overwrite the synthetic Connected state back to Disconnected mid-assertion.
        if let Some(handler) = app.sync_manager().get_sync_handler("legacy-online") {
            handler.cancel_scope();
        }
        app.sync_runtime_info_dao()
            .insert_or_update_sync_info(&online_info, Some(&connect_info))
            .unwrap();
    }

    // Connected v3 peer -> is_legacy_transport == true; disconnected v3 peer -> false.
    let snap = wait_for(&|s| {
        s.online_devices
            .iter()
            .any(|d| d.app_instance_id == "legacy-online")
            && s.offline_devices
                .iter()
                .any(|d| d.app_instance_id == "legacy-offline")
    });
    let online = snap
        .online_devices
        .iter()
        .find(|d| d.app_instance_id == "legacy-online")
        .unwrap();
    let offline = snap
        .offline_devices
        .iter()
        .find(|d| d.app_instance_id == "legacy-offline")
        .unwrap();
    assert!(online.lan.as_ref().unwrap().is_legacy_transport);
    assert!(!offline.lan.as_ref().unwrap().is_legacy_transport);

    // Saving a v4 TLS pin without changing connect_state must reactively clear the flag.
    {
        let guard = host.service_host.read().unwrap();
        let app = guard.as_ref().unwrap().app().unwrap();
        app.secure_store()
            .save_peer_tls_pin("legacy-online", &[0xAB; 32], 4)
            .unwrap();
    }

    let upgraded = wait_for(&|s| {
        s.online_devices
            .iter()
            .find(|d| d.app_instance_id == "legacy-online")
            .is_some_and(|d| !d.lan.as_ref().unwrap().is_legacy_transport)
    });
    assert!(
        !upgraded
            .online_devices
            .iter()
            .find(|d| d.app_instance_id == "legacy-online")
            .unwrap()
            .lan
            .as_ref()
            .unwrap()
            .is_legacy_transport
    );
    host.shutdown();
}

#[test]
fn shutdown_releases_presentation_services_and_database_while_host_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    let db_weak = {
        let guard = host.service_host.read().unwrap();
        let app = guard.as_ref().unwrap().app().unwrap();
        Arc::downgrade(app.database())
    };
    assert!(db_weak.upgrade().is_some());

    host.shutdown();

    // Keep `host` alive across every assertion so shutdown—not Drop—must release services and DB.
    assert!(!host.is_running());
    assert!(matches!(host.current_plugins(), Err(UiError::HostStopped)));
    assert!(matches!(host.current_devices(), Err(UiError::HostStopped)));
    assert!(matches!(
        host.current_network_interfaces(),
        Err(UiError::HostStopped)
    ));
    assert!(matches!(
        host.current_network_profile(),
        Err(UiError::HostStopped)
    ));
    assert!(matches!(
        host.current_sync_progress(),
        Err(UiError::HostStopped)
    ));
    assert!(matches!(
        host.query_history_page(HistoryQuery::default()),
        Err(UiError::HostStopped)
    ));
    assert!(host.guide.lock().unwrap().is_none());
    assert!(
        db_weak.upgrade().is_none(),
        "SQLite Database Arc must be dropped during shutdown() before AppHost is dropped"
    );
    drop(host);
}

#[test]
fn shutdown_cancels_presentation_subscriptions_and_stops_callbacks() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSettingsListener(Arc<AtomicUsize>);
    impl SettingsListener for CountingSettingsListener {
        fn on_snapshot(&self, _snapshot: SettingsSnapshot) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct CountingShortcutsListener(Arc<AtomicUsize>);
    impl ShortcutsListener for CountingShortcutsListener {
        fn on_snapshot(&self, _snapshot: ShortcutsSnapshot) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct CountingDevicesListener(Arc<AtomicUsize>);
    impl DevicesListener for CountingDevicesListener {
        fn on_devices_changed(&self, _snapshot: DevicesSnapshot) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct CountingNetworkInterfacesListener(Arc<AtomicUsize>);
    impl NetworkInterfacesListener for CountingNetworkInterfacesListener {
        fn on_snapshot(&self, _snapshot: NetworkInterfacesSnapshot) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);
    let settings_hits = Arc::new(AtomicUsize::new(0));
    let shortcuts_hits = Arc::new(AtomicUsize::new(0));
    let devices_hits = Arc::new(AtomicUsize::new(0));
    let net_ifaces_hits = Arc::new(AtomicUsize::new(0));

    let settings_listener: Arc<dyn SettingsListener> =
        Arc::new(CountingSettingsListener(settings_hits.clone()));
    let shortcuts_listener: Arc<dyn ShortcutsListener> =
        Arc::new(CountingShortcutsListener(shortcuts_hits.clone()));
    let devices_listener: Arc<dyn DevicesListener> =
        Arc::new(CountingDevicesListener(devices_hits.clone()));
    let net_ifaces_listener: Arc<dyn NetworkInterfacesListener> =
        Arc::new(CountingNetworkInterfacesListener(net_ifaces_hits.clone()));
    let settings_weak = Arc::downgrade(&settings_listener);
    let shortcuts_weak = Arc::downgrade(&shortcuts_listener);
    let devices_weak = Arc::downgrade(&devices_listener);
    let net_ifaces_weak = Arc::downgrade(&net_ifaces_listener);

    let _sub_settings = host.subscribe_settings(settings_listener);
    let _sub_shortcuts = host.subscribe_shortcuts(shortcuts_listener);
    let _sub_devices = host.subscribe_devices(devices_listener).unwrap();
    let _sub_net_ifaces = host
        .subscribe_network_interfaces(net_ifaces_listener)
        .unwrap();

    // Wait briefly so initial snapshots are delivered while host is live.
    let deadline = Instant::now() + Duration::from_secs(3);
    while (settings_hits.load(Ordering::SeqCst) == 0
        || shortcuts_hits.load(Ordering::SeqCst) == 0
        || devices_hits.load(Ordering::SeqCst) == 0
        || net_ifaces_hits.load(Ordering::SeqCst) == 0)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(settings_hits.load(Ordering::SeqCst) >= 1);
    assert!(shortcuts_hits.load(Ordering::SeqCst) >= 1);
    assert!(devices_hits.load(Ordering::SeqCst) >= 1);
    assert!(net_ifaces_hits.load(Ordering::SeqCst) >= 1);

    // Shutdown must cancel all subscription tasks and release listener Arcs even while
    // subscription handles remain alive in the caller.
    host.shutdown();

    let drop_deadline = Instant::now() + Duration::from_secs(3);
    while (settings_weak.upgrade().is_some()
        || shortcuts_weak.upgrade().is_some()
        || devices_weak.upgrade().is_some()
        || net_ifaces_weak.upgrade().is_some())
        && Instant::now() < drop_deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        settings_weak.upgrade().is_none(),
        "SettingsService subscription task must exit and release listener on host shutdown"
    );
    assert!(
        shortcuts_weak.upgrade().is_none(),
        "ShortcutsService subscription task must exit and release listener on host shutdown"
    );
    assert!(
        devices_weak.upgrade().is_none(),
        "DevicesService subscription task must exit and release listener on host shutdown"
    );
    assert!(
        net_ifaces_weak.upgrade().is_none(),
        "NetworkInterfacesService subscription task must exit and release listener on host shutdown"
    );
}

#[test]
fn crossmouse_promo_host_tracks_dismissal_locale_url_and_releases_listener_on_shutdown() {
    struct RecordingPromoListener(Arc<Mutex<Vec<CrossMousePromoSnapshot>>>);
    impl CrossMousePromoListener for RecordingPromoListener {
        fn on_crossmouse_promo_changed(&self, snapshot: CrossMousePromoSnapshot) {
            self.0.lock().unwrap().push(snapshot);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    // Without CrossMouse installed and with a single local desktop, Plugins shows TrialDiscovery
    // and Extensions shows the red-dot badge while top notice and Devices banner remain off.
    let initial = host.current_crossmouse_promo().unwrap();
    assert!(!initial.crossmouse_installed);
    assert!(!initial.has_crossmouse_entitlement);
    assert_eq!(initial.online_desktop_count, 1);
    assert!(initial.show_extensions_badge);
    assert!(!initial.show_main_window_notice);
    assert_eq!(initial.notice_kind, CrossMousePromoKind::None);
    assert_eq!(initial.devices_banner_kind, CrossMousePromoKind::None);
    assert_eq!(
        initial.plugins_card_kind,
        CrossMousePromoKind::TrialDiscovery
    );

    let received = Arc::new(Mutex::new(Vec::new()));
    let listener: Arc<dyn CrossMousePromoListener> =
        Arc::new(RecordingPromoListener(received.clone()));
    let listener_weak = Arc::downgrade(&listener);
    let _sub = host.subscribe_crossmouse_promo(listener).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while received.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!received.lock().unwrap().is_empty());

    // Switching locale updates the CrossMouse landing URL reactively.
    host.set_locale("zh").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while host.current_crossmouse_promo().unwrap().install_url
        != "https://crosspaste.com/crossmouse"
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.current_crossmouse_promo().unwrap().install_url,
        "https://crosspaste.com/crossmouse"
    );

    // Visiting Plugins page clears the Extensions/Plugins red-dot badge permanently.
    let initial = host.current_crossmouse_promo().unwrap();
    assert!(initial.show_extensions_badge);
    let after_view = host.mark_crossmouse_plugins_page_viewed().unwrap();
    assert!(!after_view.show_extensions_badge);

    // Persisted dismissal updates `state.json` cleanly without breaking `CrossMousePromoSnapshot`.
    let after_dismiss = host.dismiss_crossmouse_notice().unwrap();
    assert!(!after_dismiss.show_main_window_notice);
    assert_eq!(after_dismiss.notice_kind, CrossMousePromoKind::None);
    let after_owned_dismiss = host.dismiss_crossmouse_owned_prompt().unwrap();
    assert_eq!(
        after_owned_dismiss.devices_banner_kind,
        CrossMousePromoKind::None
    );

    let state = {
        let guard = host.service_host.read().unwrap();
        guard
            .as_ref()
            .unwrap()
            .app()
            .unwrap()
            .state_manager()
            .current()
    };
    let promo_state = state
        .crossmouse_promo
        .expect("crossmouse_promo persisted to state.json");
    assert!(promo_state.plugins_page_viewed);
    assert!(promo_state.permanently_dismissed);
    assert!(promo_state.owned_prompt_dismissed);
    assert!(promo_state.main_window_notice_completed);
    assert!(!promo_state.main_window_notice_pending);

    host.shutdown();
    let drop_deadline = Instant::now() + Duration::from_secs(3);
    while listener_weak.upgrade().is_some() && Instant::now() < drop_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        listener_weak.upgrade().is_none(),
        "CrossMousePromoService subscription task must exit and release listener on host shutdown"
    );
}

#[test]
fn crossmouse_promo_commands_succeed_even_when_state_persistence_fails() {
    let dir = tempfile::tempdir().unwrap();
    let host = start_test_host(dir.path(), 0);

    // Replace `state.json` with a directory so subsequent `StateManager::update` writes fail.
    let state_path = dir.path().join("state.json");
    let _ = std::fs::remove_file(&state_path);
    std::fs::create_dir_all(&state_path).unwrap();

    // All commands must fall back cleanly to in-memory state instead of returning Err.
    let viewed = host.mark_crossmouse_plugins_page_viewed().unwrap();
    assert!(!viewed.show_extensions_badge);

    let completed = host.complete_crossmouse_notice_action().unwrap();
    assert!(!completed.show_main_window_notice);

    let dismissed = host.dismiss_crossmouse_notice().unwrap();
    assert!(!dismissed.show_main_window_notice);
    assert_eq!(dismissed.devices_banner_kind, CrossMousePromoKind::None);

    let owned_dismissed = host.dismiss_crossmouse_owned_prompt().unwrap();
    assert_eq!(
        owned_dismissed.devices_banner_kind,
        CrossMousePromoKind::None
    );

    host.shutdown();
}

#[cfg(unix)]
#[test]
fn app_host_shutdown_cancels_in_flight_slow_plugin_promptly() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(start_test_host(dir.path(), 0));
    let plugins_root = std::path::PathBuf::from(host.plugins_directory().unwrap());
    let plugin_dir = plugins_root.join("slow-shutdown-test");
    std::fs::create_dir_all(&plugin_dir).unwrap();

    let marker = dir.path().join("plugin-started");
    let script = plugin_dir.join("slow.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho started > '{}'\nexec sleep 30\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let manifest = serde_json::json!({
        "id": "com.test.slow-shutdown",
        "name": { "en": "Slow Shutdown Test" },
        "version": "1.0.0",
        "minAppVersion": "1.0.0",
        "runtime": "process",
        "pasteTypes": ["text"],
        "output": "notification",
        "platforms": {
            "macos": { "command": ["./slow.sh"] },
            "linux": { "command": ["./slow.sh"] }
        }
    });
    std::fs::write(
        plugin_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let paste_id = {
        let (paste_dao, _) = host.paste_and_task_daos().unwrap();
        let text = "slow-plugin-input";
        let paste = PasteData {
            app_instance_id: "ui-core-test".into(),
            paste_type: PasteType::TEXT.code,
            create_time: now_epoch_millis(),
            paste_appear_item: Some(PasteItem::Text(create::text(Vec::new(), text.into(), None))),
            size: text.len() as i64,
            hash: "h-slow-plugin".into(),
            paste_state: paste_state::LOADED,
            ..Default::default()
        };
        paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    };
    let loaded = host.reload_plugins().unwrap();
    let plugin_path = loaded
        .plugins
        .iter()
        .find(|p| p.id.as_deref() == Some("com.test.slow-shutdown"))
        .expect("reloaded plugin snapshot must include test plugin")
        .directory_path
        .clone();
    let approval = PluginEnableApproval {
        id: "com.test.slow-shutdown".into(),
        version: "1.0.0".into(),
        runtime: "process".into(),
        paste_types: vec!["text".into()],
        hosts: Vec::new(),
        capabilities: Vec::new(),
    };
    let enabled = host
        .set_plugin_enabled(plugin_path.clone(), true, Some(approval))
        .unwrap();
    assert!(
        enabled
            .plugins
            .iter()
            .find(|p| p.id.as_deref() == Some("com.test.slow-shutdown"))
            .unwrap()
            .runnable,
        "approved test plugin must be runnable"
    );

    let run_host = host.clone();
    let run_dir = plugin_path;
    let run_thread =
        std::thread::spawn(move || run_host.run_plugin_on_paste(run_dir, paste_id, None));

    let start_deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(
            !run_thread.is_finished(),
            "run_plugin_on_paste exited before starting plugin: {:?}",
            run_thread.join()
        );
        assert!(
            Instant::now() < start_deadline,
            "timed out waiting for slow plugin process to start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // `run_plugin_on_paste` is now holding `storage_lifecycle_lock.read()` while waiting on the
    // 30-second plugin process. `AppHost::shutdown()` must signal cancellation before waiting for
    // `storage_lifecycle_lock.write()` so shutdown completes promptly rather than blocking for 30s.
    let shutdown_started = Instant::now();
    host.shutdown();
    let elapsed = shutdown_started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "AppHost::shutdown blocked for {elapsed:?} instead of cancelling in-flight plugin promptly"
    );

    let run_result = run_thread.join().unwrap();
    assert!(
        run_result.is_ok(),
        "in-flight cancelled plugin execution should return cleanly, got {run_result:?}"
    );
}
