use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::PasteItem;
use crosspaste_platform::pasteboard::{
    PasteboardChange, PasteboardContents, RemoteSource, Representation,
};
use crosspaste_storage::Database;
use crosspaste_storage::paste::{SourceIcon, SqlPasteDao};
use crosspaste_storage::path::UserDataPathProvider;

use super::*;

pub(crate) type RecordedWrites = Arc<Mutex<Vec<(PasteboardContents, bool)>>>;

pub(crate) fn recording_pasteboard_service(
    storage: Arc<UserDataPathProvider>,
) -> (Arc<PasteboardService>, RecordedWrites) {
    struct RecordingPasteboard {
        writes: Arc<Mutex<Vec<(PasteboardContents, bool)>>>,
        change_count: AtomicI64,
    }

    impl Pasteboard for RecordingPasteboard {
        fn change_count(&self) -> i64 {
            self.change_count.load(Ordering::Relaxed)
        }

        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count.load(Ordering::Relaxed),
                remote: RemoteSource::Local,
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

        fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
            if contents.representations.is_empty() {
                return None;
            }
            self.writes
                .lock()
                .unwrap()
                .push((contents.clone(), local_only));
            Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
        }
    }

    let writes = Arc::new(Mutex::new(Vec::new()));
    let pasteboard = Arc::new(RecordingPasteboard {
        writes: writes.clone(),
        change_count: AtomicI64::new(0),
    });
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao,
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let service = Arc::new(PasteboardService::new(
        pasteboard,
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
    ));
    (service, writes)
}

use crate::paste::capture_policy::{
    APPLE_UNIVERSAL_CLIPBOARD_TYPE, MACOS_PASTEBOARD_SOURCE_TYPE, RUSTDESK_OWNER_FORMAT,
    RUSTDESK_SOURCE, WINDOWS_CAN_INCLUDE_IN_HISTORY,
};
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::plugin::process_plugin::process_plugins;
use crate::paste::plugin::type_plugin::{FilePluginDependencies, type_plugins};

#[derive(Default)]
struct FakePasteboard {
    state: StdMutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    change_count: i64,
    own_write_origin_change_count: Option<i64>,
    remote: Option<RemoteSource>,
    concealed: bool,
    from_crosspaste: bool,
    types: Vec<String>,
    contents: Option<PasteboardContents>,
    app: Option<String>,
    app_bundle_id: Option<String>,
    explicit_source: Option<ActiveApp>,
    active_app_calls: usize,
    dwords: HashMap<String, Option<u32>>,
    dword_reads: usize,
    icon_png: Option<Vec<u8>>,
    icon_requested_bundle_ids: Vec<String>,
    read_calls: usize,
    image_only: bool,
    /// Writes that land while the content is read.
    writes_during_read: i64,
    /// The next change lookup panics.
    panic_once: bool,
    /// The next clipboard write panics.
    panic_write_once: bool,
    /// Optional synchronization barrier that pauses the next `write()` after entering the OS
    /// clipboard write path so tests can race `clear_if_matches_paste_ids` against a blocking
    /// clipboard write.
    block_write_once: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
}

impl FakePasteboard {
    fn copy(&self, text: &str) {
        let mut state = self.state.lock().unwrap();
        state.change_count += 1;
        state.own_write_origin_change_count = None;
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Text(text.into())],
        });
    }

    fn resync_own_write_echo(&self, origin_change_count: i64, text: &str) {
        let mut state = self.state.lock().unwrap();
        state.change_count += 1;
        state.own_write_origin_change_count = Some(origin_change_count);
        state.from_crosspaste = true;
        state.concealed = false;
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Text(text.into())],
        });
    }
}

impl Pasteboard for FakePasteboard {
    fn change_count(&self) -> i64 {
        self.state.lock().unwrap().change_count
    }

    fn own_write_origin_change_count(&self, live_change_count: i64) -> Option<i64> {
        let state = self.state.lock().unwrap();
        if state.change_count == live_change_count {
            state.own_write_origin_change_count
        } else {
            None
        }
    }

    fn change(&self, known: i64) -> PasteboardChange {
        let mut state = self.state.lock().unwrap();
        if std::mem::take(&mut state.panic_once) {
            drop(state);
            panic!("change lookup failed");
        }
        let moved = state.change_count != known;
        PasteboardChange {
            change_count: state.change_count,
            remote: if moved {
                state.remote.unwrap_or(RemoteSource::Local)
            } else {
                RemoteSource::Local
            },
            from_crosspaste: moved && state.from_crosspaste,
            concealed: moved && state.concealed,
            types: if moved {
                state.types.clone()
            } else {
                Vec::new()
            },
        }
    }

    fn read(&self) -> Option<PasteboardContents> {
        let mut state = self.state.lock().unwrap();
        state.read_calls += 1;
        state.change_count += state.writes_during_read;
        state.contents.clone()
    }

    fn can_skip_read(&self, _change: &PasteboardChange, options: PasteboardReadOptions) -> bool {
        !options.include_image && self.state.lock().unwrap().image_only
    }

    fn read_with_options(&self, options: PasteboardReadOptions) -> Option<PasteboardSnapshot> {
        let mut state = self.state.lock().unwrap();
        state.read_calls += 1;
        state.change_count += state.writes_during_read;
        let contents = state.contents.clone()?;
        if options.include_image {
            return Some(PasteboardSnapshot {
                contents,
                skipped_image: false,
            });
        }
        let mut skipped_image = false;
        let mut representations = Vec::new();
        for rep in contents.representations {
            if matches!(rep, Representation::Image(_)) {
                skipped_image = true;
            } else {
                representations.push(rep);
            }
        }
        Some(PasteboardSnapshot {
            contents: PasteboardContents { representations },
            skipped_image,
        })
    }

    fn active_app(&self) -> Option<ActiveApp> {
        let mut state = self.state.lock().unwrap();
        state.active_app_calls += 1;
        let name = state.app.clone()?;
        let bundle_id = state
            .app_bundle_id
            .clone()
            .unwrap_or_else(|| format!("com.example.{}", name.to_lowercase()));
        Some(ActiveApp { bundle_id, name })
    }

    fn explicit_source(&self, expected_change_count: i64) -> Option<ActiveApp> {
        let state = self.state.lock().unwrap();
        if state.change_count != expected_change_count {
            return None;
        }
        state.explicit_source.clone()
    }

    fn read_clipboard_dword(&self, format_name: &str) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        state.dword_reads += 1;
        state.dwords.get(format_name).copied().flatten()
    }

    fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
        let mut state = self.state.lock().unwrap();
        state.icon_requested_bundle_ids.push(bundle_id.to_owned());
        state.icon_png.clone()
    }

    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        let block_hook = {
            let mut state = self.state.lock().unwrap();
            if std::mem::take(&mut state.panic_write_once) {
                drop(state);
                panic!("clipboard write failed");
            }
            if contents.representations.is_empty() {
                return None;
            }
            state.block_write_once.take()
        };
        if let Some((enter_tx, release_rx)) = block_hook {
            let _ = enter_tx.send(());
            let _ = release_rx.recv();
        }
        let mut state = self.state.lock().unwrap();
        state.change_count += 1;
        state.own_write_origin_change_count = None;
        state.from_crosspaste = local_only;
        state.concealed = false;
        state.contents = Some(contents.clone());
        Some(state.change_count)
    }

    fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
        let mut state = self.state.lock().unwrap();
        if state.change_count != expected_change_count {
            return ClearClipboardOutcome::Changed;
        }
        state.change_count += 1;
        state.own_write_origin_change_count = None;
        state.from_crosspaste = false;
        state.concealed = false;
        state.contents = None;
        ClearClipboardOutcome::Cleared(state.change_count)
    }
}

struct Fixture {
    pasteboard: Arc<FakePasteboard>,
    dao: Arc<SqlPasteDao>,
    service: Arc<PasteboardService>,
}

fn fixture(config: PasteboardConfig, exclusions: &str) -> Fixture {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(
        std::env::temp_dir().join("crosspaste-test-unused-storage"),
    ));
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao.clone(),
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let pasteboard = Arc::new(FakePasteboard::default());
    let service = Arc::new(PasteboardService::new(
        pasteboard.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::new(exclusions, "[]"),
        config,
    ));
    Fixture {
        pasteboard,
        dao,
        service,
    }
}

const RECORD_PRE_LAUNCH: PasteboardConfig = PasteboardConfig {
    enable_pasteboard_listening: true,
    last_pasteboard_change_count: -1,
    paste_write_scope: PasteWriteScope::PrimaryCategory,
    content_types: ContentTypeFlags::all_enabled(),
};

async fn poll(fixture: &Fixture, first_read: bool) -> bool {
    match fixture.service.poll_pasteboard(first_read).await {
        Some(capture) => {
            capture.await.unwrap();
            true
        }
        None => false,
    }
}

fn texts(fixture: &Fixture) -> Vec<String> {
    fixture
        .dao
        .get_paste_data_list(10)
        .unwrap()
        .into_iter()
        .filter_map(|p| match p.paste_appear_item {
            Some(PasteItem::Text(t)) => Some(t.text),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_change_is_recorded_once_with_its_source() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.pasteboard.state.lock().unwrap().app = Some("Notes".into());
    fixture.pasteboard.copy("hello");
    assert!(poll(&fixture, false).await);
    assert!(!poll(&fixture, false).await, "unchanged count");
    let rows = fixture.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source.as_deref(), Some("Notes"));
    assert_eq!(texts(&fixture), ["hello"]);
}

#[tokio::test(start_paused = true)]
async fn the_content_from_before_launch_is_always_skipped() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.pasteboard.copy("before launch");
    assert!(!poll(&fixture, true).await);
    fixture.pasteboard.copy("after launch");
    assert!(poll(&fixture, false).await);
    assert_eq!(texts(&fixture), ["after launch"]);
}

#[tokio::test(start_paused = true)]
async fn own_writes_secrets_and_excluded_sources_are_not_recorded() {
    let fixture = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);
    fixture.pasteboard.state.lock().unwrap().from_crosspaste = true;
    fixture.pasteboard.copy("ours");
    assert!(!poll(&fixture, false).await);
    {
        let mut state = fixture.pasteboard.state.lock().unwrap();
        state.from_crosspaste = false;
        state.concealed = true;
    }
    fixture.pasteboard.copy("secret");
    assert!(!poll(&fixture, false).await);
    {
        let mut state = fixture.pasteboard.state.lock().unwrap();
        state.concealed = false;
        state.app = Some("1Password".into());
    }
    fixture.pasteboard.copy("from an excluded app");
    assert!(!poll(&fixture, false).await);
    assert!(texts(&fixture).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_read_that_a_write_overtook_is_discarded_and_the_next_poll_records_it() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.pasteboard.copy("mixed");
    fixture.pasteboard.state.lock().unwrap().writes_during_read = 1;
    assert!(!poll(&fixture, false).await);
    fixture.pasteboard.state.lock().unwrap().writes_during_read = 0;
    assert!(poll(&fixture, false).await);
    assert_eq!(texts(&fixture), ["mixed"]);
}

#[tokio::test(start_paused = true)]
async fn an_empty_pasteboard_is_retried_within_the_budget() {
    let calls = Arc::new(StdMutex::new(0));
    let counter = calls.clone();
    let result = exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
        let counter = counter.clone();
        async move {
            let mut calls = counter.lock().unwrap();
            *calls += 1;
            (*calls == 3).then_some("content")
        }
    })
    .await;
    assert_eq!(result, Some("content"));
    let start = Instant::now();
    let never: Option<()> =
        exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || async { None })
            .await;
    assert_eq!(never, None);
    assert_eq!(start.elapsed(), READ_RETRY_BUDGET);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panicking_poll_is_logged_and_polling_goes_on() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.service.start();
    // Let the initial poll establish the pre-launch baseline before injecting a panic.
    tokio::time::sleep(Duration::from_millis(50)).await;
    fixture.pasteboard.state.lock().unwrap().panic_once = true;
    fixture.pasteboard.copy("after a failed poll");
    let mut recorded = Vec::new();
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        recorded = texts(&fixture);
        if !recorded.is_empty() {
            break;
        }
    }
    fixture.service.stop();
    assert!(!fixture.pasteboard.state.lock().unwrap().panic_once);
    assert_eq!(recorded, ["after a failed poll"]);
}

fn text_paste(text: &str) -> PasteData {
    let item = PasteItem::Text(crosspaste_core::paste::create::text(
        vec!["Unicode String".into()],
        text.into(),
        None,
    ));
    PasteData {
        id: 1,
        app_instance_id: "peer".into(),
        paste_type: item.paste_type().code,
        paste_appear_item: Some(item),
        ..PasteData::default()
    }
}

#[tokio::test(start_paused = true)]
async fn own_writes_track_ownership_and_are_never_recaptured() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    assert!(!fixture.service.is_owner());

    // Write with local_only = false: even without the com.crosspaste marker, ownership
    // keeps the poll loop from recapturing our own write.
    let paste = text_paste("from crosspaste");
    assert!(
        fixture
            .service
            .try_write_pasteboard(&paste, false, None)
            .await
    );
    assert!(fixture.service.is_owner());
    assert!(!poll(&fixture, false).await);
    assert!(fixture.service.is_owner());
    assert!(texts(&fixture).is_empty());

    // Another app copies: ownership is lost and the new content is captured.
    fixture.pasteboard.copy("from another app");
    assert!(poll(&fixture, false).await);
    assert!(!fixture.service.is_owner());
    assert_eq!(texts(&fixture), ["from another app"]);

    // Single-item write with local_only = true sets both ownership and the marker.
    let item = PasteItem::Text(crosspaste_core::paste::create::text(
        vec!["Unicode String".into()],
        "single item".into(),
        None,
    ));
    assert!(fixture.service.try_write_pasteboard_item(&item, true).await);
    assert!(fixture.service.is_owner());
    assert!(fixture.pasteboard.state.lock().unwrap().from_crosspaste);
    assert!(!poll(&fixture, false).await);
    assert_eq!(texts(&fixture), ["from another app"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn enqueue_remote_paste_conflates_and_writes_newest() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.service.enqueue_remote_paste(text_paste("first"));
    fixture.service.enqueue_remote_paste(text_paste("second"));
    fixture.service.start();
    for _ in 0..30 {
        let contents = fixture.pasteboard.state.lock().unwrap().contents.clone();
        if contents
            .as_ref()
            .is_some_and(|c| c.representations == [Representation::Text("second".into())])
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fixture.service.stop();
    assert_eq!(
        fixture.pasteboard.state.lock().unwrap().contents,
        Some(PasteboardContents {
            representations: vec![Representation::Text("second".into())],
        })
    );
    assert!(fixture.pasteboard.state.lock().unwrap().from_crosspaste);
}

#[tokio::test(start_paused = true)]
async fn enqueue_remote_paste_is_ignored_when_listening_is_disabled() {
    let fixture = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: false,
            ..RECORD_PRE_LAUNCH
        },
        "[]",
    );
    fixture.service.enqueue_remote_paste(text_paste("ignored"));
    assert!(
        fixture
            .service
            .remote_write_state
            .lock()
            .unwrap()
            .queued
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panicking_remote_write_is_logged_and_subsequent_writes_still_run() {
    let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
    fixture.pasteboard.state.lock().unwrap().panic_write_once = true;
    fixture.service.start();
    fixture.service.enqueue_remote_paste(text_paste("panics"));
    for _ in 0..30 {
        if !fixture.pasteboard.state.lock().unwrap().panic_write_once {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!fixture.pasteboard.state.lock().unwrap().panic_write_once);

    fixture
        .service
        .enqueue_remote_paste(text_paste("after panic"));
    for _ in 0..30 {
        let contents = fixture.pasteboard.state.lock().unwrap().contents.clone();
        if contents
            .as_ref()
            .is_some_and(|c| c.representations == [Representation::Text("after panic".into())])
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fixture.service.stop();
    assert_eq!(
        fixture.pasteboard.state.lock().unwrap().contents,
        Some(PasteboardContents {
            representations: vec![Representation::Text("after panic".into())],
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn universal_clipboard_narrows_sync_targets_to_non_apple_peers() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::routing::post;
    use crosspaste_core::platform::Platform;
    use crosspaste_storage::sync::sync_state;

    use crate::config::AppConfig;
    use crate::endpoint_info_factory::EndpointInfoFactory;
    use crate::net::paste_client::PasteClient;
    use crate::net::response::success_response;
    use crate::net::sync_info_factory::SyncInfoFactory;
    use crate::net::ws::WsSessionManager;
    use crate::paste::image_handler::tests::Recorder;
    use crate::routing::sync::{SyncRouting, sync_routing};
    use crate::sync::paste_sync_service::PasteSyncService;
    use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let iphone = Device::new("iphone");
    let pixel = Device::new("pixel");
    desktop.pair(&iphone);
    desktop.pair(&pixel);

    let serve_peer = |peer: &Device, platform_name: &str, hits: Arc<AtomicUsize>| {
        let mut platform = crate::platform_utils::platform().clone();
        platform.name = platform_name.into();
        let (port_tx, port_rx) = tokio::sync::watch::channel(0);
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            peer.app_info.clone(),
            EndpointInfoFactory::new(port_rx, platform),
        ));
        let routing = Arc::new(SyncRouting {
            app_info: peer.app_info.clone(),
            network_interface_service: peer.network_interface_service.clone(),
            secure_store: peer.secure_store.clone(),
            sync_info_factory,
            sync_manager: peer.sync_manager(),
            control_challenge_store: Default::default(),
            enable_remote_show_pairing_code: true,
            config_manager: None,
            acceptance_window: Arc::new(
                crate::pairing::acceptance_window::PairingAcceptanceWindow::with_defaults(
                    crate::pairing::system_clock(),
                ),
            ),
            show_pairing_code_tx: None,
            qr_token_service: None,
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: None,
            nearby_devices: None,
        });
        let router = sync_routing(routing)
            .route(
                "/sync/paste",
                post(move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::Relaxed);
                        success_response()
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                peer.secure_store.clone(),
                crate::net::plugin::server_encryption::server_encryption,
            ));
        async move {
            let served = serve(router).await;
            port_tx.send_replace(served.port);
            served
        }
    };

    let apple_hits = Arc::new(AtomicUsize::new(0));
    let apple_peer = serve_peer(&iphone, Platform::IPHONE, apple_hits.clone()).await;

    let android_hits = Arc::new(AtomicUsize::new(0));
    let android_peer = serve_peer(&pixel, Platform::ANDROID, android_hits.clone()).await;

    let save_platform = |peer: &str, port: u16, platform_name: &str| {
        use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
        let mut platform = crate::platform_utils::platform().clone();
        platform.name = platform_name.into();
        let sync_info = SyncInfo {
            app_info: crate::app_info_factory::create_app_info(peer.into()),
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Peer".into(),
                platform,
                host_info_list: Vec::new(),
                port: i32::from(port),
            },
        };
        desktop
            .dao
            .insert_or_update_sync_info(&sync_info, None)
            .unwrap();
    };
    let iphone_info = desktop.know(
        &iphone,
        apple_peer.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    save_platform(iphone.id(), apple_peer.port, Platform::IPHONE);
    desktop.dao.update_connect_info(&iphone_info).unwrap();

    let pixel_info = desktop.know(
        &pixel,
        android_peer.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    save_platform(pixel.id(), android_peer.port, Platform::ANDROID);
    desktop.dao.update_connect_info(&pixel_info).unwrap();

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| {
        manager.get_sync_handler("iphone").is_some() && manager.get_sync_handler("pixel").is_some()
    })
    .await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let (sync_service, queue) = PasteSyncService::new(
        desktop.id().into(),
        dao.clone(),
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &AppConfig::default(),
    );
    let sync_service = Arc::new(sync_service.with_sync_manager(manager.clone()));
    let worker = tokio::spawn(sync_service.clone().run_sync_jobs(queue));

    let release = Arc::new(
        PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(8 << 20, storage.clone()),
        )
        .with_paste_sync(sync_service.sync_queue().clone()),
    );
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: desktop.id().into(),
        max_backup_file_size: 1,
        user_data_path_provider: storage,
        image_writer: Arc::new(Recorder::default()),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        desktop.id().into(),
        dao.clone(),
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let pasteboard = Arc::new(FakePasteboard::default());
    let service = Arc::new(PasteboardService::new(
        pasteboard.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        RECORD_PRE_LAUNCH,
    ));

    {
        let mut state = pasteboard.state.lock().unwrap();
        state.change_count = 1;
        state.remote = Some(RemoteSource::UniversalClipboard);
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Text("from iphone".into())],
        });
    }

    let task = service.poll_pasteboard(false).await.unwrap();
    task.await.unwrap();
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
    assert_eq!(
        manager
            .get_sync_handler("pixel")
            .unwrap()
            .current_sync_runtime_info()
            .connect_state,
        sync_state::CONNECTED
    );

    wait_until(|| android_hits.load(Ordering::Relaxed) == 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(apple_hits.load(Ordering::Relaxed), 0);
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);

    // Xcode DeviceSync also counts as remote and narrows to non-Apple peers.
    {
        let mut state = pasteboard.state.lock().unwrap();
        state.change_count = 2;
        state.remote = Some(RemoteSource::DeviceSync);
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Text("from xcode device".into())],
        });
    }
    let task = service.poll_pasteboard(false).await.unwrap();
    task.await.unwrap();
    wait_until(|| android_hits.load(Ordering::Relaxed) == 2).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(apple_hits.load(Ordering::Relaxed), 0);
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 2);

    worker.abort();
    let _ = worker.await;
    manager.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn local_capture_caches_source_app_icon_once_and_skips_excluded_and_unsafe_sources() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "local-mac".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "local-mac".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage.clone(),
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "local-mac".into(),
        dao,
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let pasteboard = Arc::new(FakePasteboard::default());
    let service = Arc::new(
        PasteboardService::new(
            pasteboard.clone(),
            consumer,
            producer,
            DesktopSourceExclusionService::new(r#"["1Password"]"#, "[]"),
            RECORD_PRE_LAUNCH,
        )
        .with_local_icon_cache("local-mac".into(), storage.clone()),
    );
    // Spawn only the icon saver worker (not the 280 ms polling loop) so the test drives
    // `poll_pasteboard` deterministically while verifying serial background icon saving.
    let icon_worker = tokio::spawn(service.icon_saver.as_ref().unwrap().clone().run());

    let png_bytes = b"\x89PNG\r\n\x1a\nfake-icon".to_vec();

    // 1. First copy from Notes saves its icon to icons/local-mac/Notes.png.
    {
        let mut state = pasteboard.state.lock().unwrap();
        state.app = Some("Notes".into());
        state.app_bundle_id = Some("com.apple.Notes".into());
        state.icon_png = Some(png_bytes.clone());
    }
    pasteboard.copy("first");
    service.poll_pasteboard(false).await.unwrap().await.unwrap();

    let icon = SourceIcon::new(&storage, "local-mac", "Notes").unwrap();
    for _ in 0..50 {
        if icon.is_cached().unwrap_or(false) && service.is_icon_save_idle() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(service.is_icon_save_idle());
    assert_eq!(icon.read().unwrap(), png_bytes);
    assert_eq!(
        pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
        vec!["com.apple.Notes"]
    );

    // 2. Second copy from Notes after the worker is idle goes through the worker again,
    //    hits `icon.is_cached() == Ok(true)`, and does NOT re-render the icon.
    pasteboard.copy("second");
    service.poll_pasteboard(false).await.unwrap().await.unwrap();
    for _ in 0..50 {
        if service.is_icon_save_idle() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(service.is_icon_save_idle());
    assert_eq!(
        pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
        vec!["com.apple.Notes"]
    );

    // 3. Excluded source does not save an icon.
    pasteboard.state.lock().unwrap().app = Some("1Password".into());
    pasteboard.copy("secret");
    assert!(service.poll_pasteboard(false).await.is_none());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
        vec!["com.apple.Notes"]
    );
    assert!(
        !SourceIcon::new(&storage, "local-mac", "1Password")
            .unwrap()
            .is_cached()
            .unwrap()
    );

    // 4. Unsafe source name is skipped without error or extra icon requests.
    pasteboard.state.lock().unwrap().app = Some("../evil".into());
    pasteboard.copy("weird");
    service.poll_pasteboard(false).await.unwrap().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        pasteboard.state.lock().unwrap().icon_requested_bundle_ids,
        vec!["com.apple.Notes"]
    );

    icon_worker.abort();
    let _ = icon_worker.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_after_pause_always_skips_pre_resume_content() {
    use crate::config::{AppConfig, ConfigManager};
    use crate::state::{AppState, StateManager};

    let f = fixture(RECORD_PRE_LAUNCH, "[]");
    let cfg_dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.pasteboard.listening = true;
    initial.pasteboard.source_exclusions = vec!["1Password".into()];
    let manager = Arc::new(ConfigManager::for_user_dir(cfg_dir.path(), initial));
    let state_manager = Arc::new(StateManager::for_user_dir(
        cfg_dir.path(),
        AppState::default(),
    ));
    f.service.attach_config_manager(&manager);
    f.service.attach_state_manager(&state_manager);

    // Initial active copy establishes change_count = 1.
    f.pasteboard.copy("initial");
    assert!(poll(&f, false).await);
    assert_eq!(texts(&f), ["initial"]);

    // Pause listening -> persists lastPasteboardChangeCount = 1 in state.json (not config.json).
    manager.update(|c| c.pasteboard.listening = false).unwrap();
    assert!(!poll(&f, false).await);
    assert_eq!(state_manager.current().last_pasteboard_change_count, 1);

    // Copy from an excluded app while paused -> change_count becomes 2.
    f.pasteboard.state.lock().unwrap().app = Some("1Password".into());
    f.pasteboard.copy("secret-while-paused");
    assert!(!poll(&f, false).await);

    // Resume while CrossPaste is in front -> skips "secret-while-paused", syncs to 2.
    f.pasteboard.state.lock().unwrap().app = Some(APP_NAME.into());
    manager.update(|c| c.pasteboard.listening = true).unwrap();
    assert!(!poll(&f, false).await);
    assert_eq!(texts(&f), ["initial"]);

    // Subsequent copy from a non-excluded app while active IS recorded.
    f.pasteboard.state.lock().unwrap().app = Some("Notes".into());
    f.pasteboard.copy("after-resume-1");
    assert!(poll(&f, false).await);
    assert_eq!(texts(&f), ["after-resume-1", "initial"]);

    // Pause and resume with NO clipboard change -> must not duplicate.
    manager.update(|c| c.pasteboard.listening = false).unwrap();
    assert!(!poll(&f, false).await);
    manager.update(|c| c.pasteboard.listening = true).unwrap();
    assert!(!poll(&f, false).await);
    assert_eq!(texts(&f), ["after-resume-1", "initial"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_source_exclusion_updates_take_effect_without_restart() {
    use crate::config::{AppConfig, ConfigManager};

    let f = fixture(RECORD_PRE_LAUNCH, "[]");
    let cfg_dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(ConfigManager::for_user_dir(
        cfg_dir.path(),
        AppConfig::default(),
    ));
    f.service.attach_config_manager(&manager);

    f.pasteboard.state.lock().unwrap().app = Some("Bitwarden".into());
    f.pasteboard.copy("before-exclude");
    assert!(poll(&f, false).await);
    assert_eq!(texts(&f), ["before-exclude"]);

    manager
        .update(|c| c.pasteboard.source_exclusions = vec!["Bitwarden".into()])
        .unwrap();
    f.pasteboard.copy("after-exact-exclude");
    assert!(!poll(&f, false).await);

    manager
        .update(|c| {
            c.pasteboard.source_exclusions.clear();
            c.pasteboard.source_exclusion_patterns = vec!["warden".into()];
        })
        .unwrap();
    f.pasteboard.copy("after-pattern-exclude");
    assert!(!poll(&f, false).await);
    assert_eq!(texts(&f), ["before-exclude"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn current_paste_id_tracks_live_clipboard_and_clears_on_external_or_skipped_copy() {
    let f = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);

    // Pre-launch clipboard content is ignored and must not populate current_paste_id.
    f.pasteboard.copy("pre-launch");
    assert!(!poll(&f, true).await);
    assert_eq!(f.service.current_paste_id().await, None);

    // Captured normal copy binds current_paste_id to the released paste at this change_count.
    f.pasteboard.copy("captured-first");
    assert!(poll(&f, false).await);
    let first_id = f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id;
    assert_eq!(f.service.current_paste_id().await, Some(first_id));

    // Even BEFORE the next poll runs, a brand-new external copy invalidates current_paste_id.
    f.pasteboard.state.lock().unwrap().app = Some("1Password".into());
    f.pasteboard.copy("secret-external");
    assert_eq!(f.service.current_paste_id().await, None);

    // Excluded copy skipped by poll keeps current_paste_id cleared.
    assert!(!poll(&f, false).await);
    assert_eq!(f.service.current_paste_id().await, None);

    // Writing a stored paste via CrossPaste re-binds current_paste_id to that paste.
    let first_paste = f.dao.get_loaded_paste_data(first_id).unwrap().unwrap();
    assert!(
        f.service
            .try_write_pasteboard(&first_paste, true, None)
            .await
    );
    assert_eq!(f.service.current_paste_id().await, Some(first_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn current_paste_id_rebinds_after_intervening_external_event_and_own_echo_resync() {
    let f = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);

    // Capture a stored history record.
    f.pasteboard.copy("history-item");
    assert!(poll(&f, false).await);
    let history_id = f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id;
    let history_paste = f.dao.get_loaded_paste_data(history_id).unwrap().unwrap();

    // Write the stored paste back to the clipboard (records write_change_count + history_id).
    assert!(
        f.service
            .try_write_pasteboard(&history_paste, true, None)
            .await
    );
    let write_count = f.pasteboard.change_count();
    assert_eq!(f.service.current_paste_id().await, Some(history_id));
    assert!(f.service.is_owner());

    // An already-queued external selection arrives before our Wayland echo; polling clears
    // ownership and `current_paste` for the intervening external event.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.from_crosspaste = false;
        state.app = Some("1Password".into());
    }
    f.pasteboard.copy("intervening-external");
    assert!(!poll(&f, false).await);
    assert_eq!(f.service.current_paste_id().await, None);
    assert!(!f.service.is_owner());

    // Our delayed Wayland echo arrives and resyncs snapshot metadata under a new monotonic
    // change_count while carrying `own_write_origin_change_count = Some(write_count)`.
    f.pasteboard
        .resync_own_write_echo(write_count, "history-item");

    // Even before the poll wakes up, `current_paste_id` resolves back to `history_id`.
    assert_eq!(f.service.current_paste_id().await, Some(history_id));

    // Polling observes the resynced own echo as our own write (no duplicate capture), restores
    // ownership, and rebinds `current_paste` to the new change_count.
    assert!(!poll(&f, false).await);
    assert!(f.service.is_owner());
    assert_eq!(f.service.current_paste_id().await, Some(history_id));

    // A subsequent genuine external copy clears `own_write_origin_change_count` and invalidates
    // `current_paste_id` again.
    f.pasteboard.state.lock().unwrap().from_crosspaste = false;
    f.pasteboard.copy("later-external");
    assert_eq!(f.service.current_paste_id().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_image_copy_keeps_current_paste_id_bound_to_kept_record() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: Arc::new(crate::paste::image_handler::tests::Recorder::default()),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao.clone(),
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let pasteboard = Arc::new(FakePasteboard::default());
    let service = Arc::new(PasteboardService::new(
        pasteboard.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        RECORD_PRE_LAUNCH,
    ));
    let f = Fixture {
        pasteboard,
        dao,
        service,
    };
    let png = b"duplicate-png-bytes".to_vec();

    // First copy of the PNG creates and binds record 1.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count += 1;
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Image(png.clone())],
        });
    }
    assert!(poll(&f, false).await);
    let first_id = f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id;
    assert_eq!(f.service.current_paste_id().await, Some(first_id));

    // Second copy of the exact same PNG within the dedup window discards the duplicate row
    // while keeping the active clipboard bound to the retained record.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count += 1;
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Image(png)],
        });
    }
    assert!(poll(&f, false).await);
    assert_eq!(f.dao.get_paste_data_list(10).unwrap().len(), 1);
    assert_eq!(f.service.current_paste_id().await, Some(first_id));
}

#[tokio::test]
async fn push_change_watcher_wakes_capture_loop_and_drops_on_stop() {
    use std::sync::atomic::AtomicBool;

    struct PushPasteboard {
        inner: FakePasteboard,
        callback: StdMutex<Option<Box<dyn Fn() + Send + Sync>>>,
        dropped: Arc<AtomicBool>,
    }

    struct DropGuard(Arc<AtomicBool>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Pasteboard for PushPasteboard {
        fn change_count(&self) -> i64 {
            self.inner.change_count()
        }
        fn change(&self, known: i64) -> PasteboardChange {
            self.inner.change(known)
        }
        fn read(&self) -> Option<PasteboardContents> {
            self.inner.read()
        }
        fn active_app(&self) -> Option<ActiveApp> {
            self.inner.active_app()
        }
        fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
            self.inner.write(contents, local_only)
        }
        fn subscribe_changes(
            &self,
            on_change: Box<dyn Fn() + Send + Sync>,
        ) -> Option<Box<dyn Send + Sync>> {
            *self.callback.lock().unwrap() = Some(on_change);
            Some(Box::new(DropGuard(self.dropped.clone())))
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let pasteboard = Arc::new(PushPasteboard {
        inner: FakePasteboard::default(),
        callback: StdMutex::new(None),
        dropped: dropped.clone(),
    });

    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(
        std::env::temp_dir().join("crosspaste-test-push-watcher"),
    ));
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao.clone(),
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let service = Arc::new(PasteboardService::new(
        pasteboard.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
    ));

    service.start();
    // Let the initial pre-launch sync run and enter `select!`.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!dropped.load(Ordering::SeqCst));

    // Copy and fire the push callback; capture should finish well before the 1s fallback poll.
    pasteboard.inner.copy("pushed-in-realtime");
    if let Some(cb) = pasteboard.callback.lock().unwrap().as_ref() {
        cb();
    }

    let deadline = Instant::now() + Duration::from_millis(500);
    while dao.get_latest_loaded_paste_data().unwrap().is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let loaded = dao
        .get_latest_loaded_paste_data()
        .unwrap()
        .expect("pushed paste should be released well before fallback interval");
    assert_eq!(
        loaded.paste_search_content.as_deref(),
        Some("pushed in realtime")
    );

    service.stop();
    assert!(
        dropped.load(Ordering::SeqCst),
        "watcher guard must be dropped synchronously on stop()"
    );
}

#[tokio::test]
async fn explicit_source_overrides_frontmost_app_and_honors_exclusions() {
    let f = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
        r#"["Bitwarden"]"#,
    );
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Ghostty".into());
        state.types = vec![
            "public.utf8-plain-text".into(),
            MACOS_PASTEBOARD_SOURCE_TYPE.into(),
        ];
        state.explicit_source = Some(ActiveApp {
            bundle_id: "com.apple.calculator".into(),
            name: "Calculator".into(),
        });
    }
    f.pasteboard.copy("42");

    let handle = f.service.poll_pasteboard(false).await.unwrap();
    handle.await.unwrap();

    let stored = f.dao.get_latest_loaded_paste_data().unwrap().unwrap();
    assert_eq!(stored.source.as_deref(), Some("Calculator"));
    assert!(!stored.remote);
    assert_eq!(f.pasteboard.state.lock().unwrap().active_app_calls, 0);

    // Background password manager declaring explicit source must be excluded even when a
    // non-excluded app is frontmost.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.explicit_source = Some(ActiveApp {
            bundle_id: "com.bitwarden.desktop".into(),
            name: "Bitwarden".into(),
        });
    }
    f.pasteboard.copy("top-secret");
    assert!(f.service.poll_pasteboard(false).await.is_none());
    assert_eq!(
        f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id,
        stored.id
    );
}

#[tokio::test]
async fn rustdesk_conflict_rule_attributes_local_only_and_skips_frontmost_app() {
    let f = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
        r#"["Bitwarden"]"#,
    );
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Bitwarden".into());
        state.types = vec![
            "public.utf8-plain-text".into(),
            RUSTDESK_OWNER_FORMAT.into(),
        ];
    }
    f.pasteboard.copy("from-remote-desktop");

    let handle = f.service.poll_pasteboard(false).await.unwrap();
    handle.await.unwrap();

    let stored = f.dao.get_latest_loaded_paste_data().unwrap().unwrap();
    assert_eq!(stored.source.as_deref(), Some(RUSTDESK_SOURCE));
    assert!(
        stored.remote,
        "RustDesk LocalOnly capture must set remote=true"
    );
    assert_eq!(f.pasteboard.state.lock().unwrap().active_app_calls, 0);
}

#[tokio::test]
async fn universal_clipboard_counter_waits_for_pre_launch_exclusion_and_concealed_checks() {
    let f = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
        r#"["Notes"]"#,
    );
    let uc_rx = f.service.subscribe_universal_clipboard();

    // 1. Pre-launch Universal Clipboard content is skipped without notifying.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Safari".into());
        state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
    }
    f.pasteboard.copy("pre-launch");
    assert!(f.service.poll_pasteboard(true).await.is_none());
    assert_eq!(*uc_rx.borrow(), 0);

    // 2. Excluded source does not notify.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Notes".into());
        state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
    }
    f.pasteboard.copy("excluded");
    assert!(f.service.poll_pasteboard(false).await.is_none());
    assert_eq!(*uc_rx.borrow(), 0);

    // 3. Concealed Universal Clipboard content does not notify.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Safari".into());
        state.types = vec![
            APPLE_UNIVERSAL_CLIPBOARD_TYPE.into(),
            "org.nspasteboard.ConcealedType".into(),
        ];
    }
    f.pasteboard.copy("secret");
    assert!(f.service.poll_pasteboard(false).await.is_none());
    assert_eq!(*uc_rx.borrow(), 0);

    // 4. Allowed Universal Clipboard content notifies and captures.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Safari".into());
        state.types = vec![APPLE_UNIVERSAL_CLIPBOARD_TYPE.into()];
    }
    f.pasteboard.copy("allowed");
    let handle = f.service.poll_pasteboard(false).await.unwrap();
    handle.await.unwrap();
    assert_eq!(*uc_rx.borrow(), 1);
}

#[tokio::test]
async fn windows_can_include_in_history_skips_dword_read_for_excluded_source() {
    let f = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
        r#"["Bitwarden"]"#,
    );
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Bitwarden".into());
        state.types = vec![WINDOWS_CAN_INCLUDE_IN_HISTORY.into()];
        state
            .dwords
            .insert(WINDOWS_CAN_INCLUDE_IN_HISTORY.into(), Some(0));
    }
    f.pasteboard.copy("excluded-secret");
    assert!(f.service.poll_pasteboard(false).await.is_none());
    assert_eq!(f.pasteboard.state.lock().unwrap().dword_reads, 0);

    // Non-excluded source with DWORD=0 is concealed.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.app = Some("Notepad".into());
    }
    f.pasteboard.copy("concealed-secret");
    assert!(f.service.poll_pasteboard(false).await.is_none());
    assert_eq!(f.pasteboard.state.lock().unwrap().dword_reads, 1);

    // Non-excluded source with DWORD=1 is captured.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state
            .dwords
            .insert(WINDOWS_CAN_INCLUDE_IN_HISTORY.into(), Some(1));
    }
    f.pasteboard.copy("allowed-text");
    let handle = f.service.poll_pasteboard(false).await.unwrap();
    handle.await.unwrap();
    assert!(f.dao.get_latest_loaded_paste_data().unwrap().is_some());
}

#[tokio::test]
async fn legacy_software_compatibility_config_forwards_supplement_ansi_text_option() {
    struct OptionRecordingPasteboard {
        recorded_options: Arc<StdMutex<Vec<bool>>>,
        change_count: AtomicI64,
    }

    impl Pasteboard for OptionRecordingPasteboard {
        fn change_count(&self) -> i64 {
            self.change_count.load(Ordering::Relaxed)
        }
        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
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
            Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
        }
        fn write_with_options(
            &self,
            _contents: &PasteboardContents,
            _local_only: bool,
            supplement_ansi_text: bool,
        ) -> Option<i64> {
            self.recorded_options
                .lock()
                .unwrap()
                .push(supplement_ansi_text);
            Some(self.change_count.fetch_add(1, Ordering::Relaxed) + 1)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let recorded = Arc::new(StdMutex::new(Vec::new()));
    let pb = Arc::new(OptionRecordingPasteboard {
        recorded_options: recorded.clone(),
        change_count: AtomicI64::new(0),
    });
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    ));
    let plugins = type_plugins(FilePluginDependencies {
        app_instance_id: "test-instance".into(),
        max_backup_file_size: 32,
        user_data_path_provider: storage,
        image_writer: crate::paste::system_image_writer(),
    });
    let consumer = Arc::new(TransferableConsumer::new(
        "test-instance".into(),
        dao,
        release,
        plugins.clone(),
    ));
    let producer = Arc::new(TransferableProducer::new(plugins));
    let service = PasteboardService::new(
        pb,
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
    );
    let cm = Arc::new(crate::config::ConfigManager::for_user_dir(
        dir.path(),
        crate::config::AppConfig::default(),
    ));
    service.attach_config_manager(&cm);

    let item = PasteItem::Text(crosspaste_core::paste::create::text(
        vec!["Unicode String".into()],
        "legacy test".into(),
        None,
    ));
    assert!(service.try_write_pasteboard_item(&item, true).await);

    cm.update(|c| c.platform.windows.legacy_software_compatibility = true)
        .unwrap();
    assert!(service.try_write_pasteboard_item(&item, true).await);

    assert_eq!(*recorded.lock().unwrap(), vec![false, true]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pasteboard_service_resumes_polling_and_remote_writes_after_stop_and_restart() {
    let f = fixture(
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 0,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: ContentTypeFlags::all_enabled(),
        },
        "[]",
    );

    // First lifecycle: start, observe baseline, capture a new local copy, then stop.
    f.service.start();
    tokio::time::sleep(Duration::from_millis(80)).await;
    f.pasteboard.copy("before-stop");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(latest) = f.dao.get_latest_loaded_paste_data().unwrap()
            && latest.paste_appear_item.as_ref().is_some_and(
                |item| matches!(item, PasteItem::Text(text) if text.text == "before-stop"),
            )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "first start() failed to capture clipboard text"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    f.service.stop();
    // Allow aborted tasks to finish dropping all prior `stop_rx` receivers.
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Second lifecycle on the same instance: `start()` must reset `stop_tx` even with zero
    // receivers so both the polling loop and remote writer resume normally.
    f.service.start();
    tokio::time::sleep(Duration::from_millis(80)).await;
    f.pasteboard.copy("after-restart");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(latest) = f.dao.get_latest_loaded_paste_data().unwrap()
            && latest.paste_appear_item.as_ref().is_some_and(
                |item| matches!(item, PasteItem::Text(text) if text.text == "after-restart"),
            )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "restarted PasteboardService failed to capture clipboard text"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let remote_paste = PasteData {
        id: 999,
        app_instance_id: "remote-peer".into(),
        remote: true,
        paste_type: crosspaste_core::paste::PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".into()],
            "remote-after-restart".into(),
            None,
        ))),
        ..PasteData::default()
    };
    f.service.enqueue_remote_paste(remote_paste);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if f.pasteboard
            .state
            .lock()
            .unwrap()
            .contents
            .as_ref()
            .is_some_and(|contents| {
                contents
                    .representations
                    .iter()
                    .any(|rep| matches!(rep, Representation::Text(text) if text == "remote-after-restart"))
            })
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "restarted PasteboardService failed to write remote paste"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    f.service.stop();
}

#[tokio::test]
async fn disabled_image_skips_read_for_image_only_and_keeps_non_image_in_mixed_copies() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::AppConfig::default();
    cfg.pasteboard.content_types.image = false;
    let config_manager = Arc::new(crate::config::ConfigManager::for_user_dir(dir.path(), cfg));
    let f = fixture(
        PasteboardConfig {
            content_types: config_manager.current().pasteboard.content_type_flags(),
            ..RECORD_PRE_LAUNCH
        },
        "[]",
    );
    f.service.attach_config_manager(&config_manager);

    // 1. Image-only copy: `can_skip_read` short-circuits before `read_with_options`, creating
    //    no history row and never calling `read` or `active_app`.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count = 1;
        state.image_only = true;
        state.app = Some("Preview".into());
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Image(b"png-bytes".to_vec())],
        });
    }
    assert!(!poll(&f, false).await);
    assert_eq!(f.pasteboard.state.lock().unwrap().read_calls, 0);
    assert_eq!(f.pasteboard.state.lock().unwrap().active_app_calls, 0);
    assert!(f.dao.get_paste_data_list(10).unwrap().is_empty());

    // 2. Mixed HTML + Image copy: HTML stays recorded while image is skipped.
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count = 2;
        state.image_only = false;
        state.contents = Some(PasteboardContents {
            representations: vec![
                Representation::Html("<p>hello</p>".into()),
                Representation::Text("hello".into()),
                Representation::Image(b"png-bytes".to_vec()),
            ],
        });
    }
    assert!(poll(&f, false).await);
    assert_eq!(f.pasteboard.state.lock().unwrap().read_calls, 1);
    let rows = f.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].paste_type(),
        crosspaste_core::paste::PasteType::HTML
    );
    assert!(
        !rows[0]
            .appear_items()
            .any(|item| matches!(item, PasteItem::Images(_)))
    );

    // 3. Runtime config toggle: disabling HTML strips HTML from a webpage copy and keeps Text.
    config_manager
        .update(|c| c.pasteboard.content_types.html = false)
        .unwrap();
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count = 3;
        state.contents = Some(PasteboardContents {
            representations: vec![
                Representation::Html("<b>webpage</b>".into()),
                Representation::Text("webpage".into()),
            ],
        });
    }
    assert!(poll(&f, false).await);
    let rows = f.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].paste_type(),
        crosspaste_core::paste::PasteType::TEXT
    );
    assert!(rows[0].paste_collection.paste_items.is_empty());

    // 4. All content types disabled: completely skips reading the clipboard.
    config_manager
        .update(|c| {
            c.pasteboard.content_types = crate::config::ContentTypesConfig {
                text: false,
                url: false,
                html: false,
                rtf: false,
                image: false,
                file: false,
                color: false,
                ..Default::default()
            };
        })
        .unwrap();
    {
        let mut state = f.pasteboard.state.lock().unwrap();
        state.change_count = 4;
        state.contents = Some(PasteboardContents {
            representations: vec![Representation::Text("ignored".into())],
        });
    }
    assert!(!poll(&f, false).await);
    assert_eq!(f.pasteboard.state.lock().unwrap().read_calls, 2);
    assert_eq!(f.dao.get_paste_data_list(10).unwrap().len(), 2);
}

#[tokio::test]
async fn clear_if_matches_drops_queued_and_cancels_in_flight_expired_remote_write() {
    let f = fixture(RECORD_PRE_LAUNCH, "[]");

    // 1. Queued remote paste expires before `run_remote_writer` picks it up: clearing must drop
    //    it from the queue so it never lands on the OS clipboard.
    let mut queued_expired = text_paste("expired-remote-queued");
    queued_expired.id = 701;
    f.service.enqueue_remote_paste(queued_expired);
    assert_eq!(
        f.service.clear_if_matches_paste_ids(&[701]).await,
        ClearClipboardAttempt::NotMatchedOrChanged
    );
    assert!(
        crate::concurrency::lock(&f.service.remote_write_state)
            .queued
            .is_none(),
        "expired queued remote paste must be removed before run_remote_writer can write it"
    );
    assert!(f.pasteboard.state.lock().unwrap().contents.is_none());
    assert_eq!(f.pasteboard.state.lock().unwrap().change_count, 0);

    // 2. In-flight remote paste expires while waiting on `write_lock`: `clear_if_matches_paste_ids`
    //    marks it cancelled so `try_write_remote_pasteboard` skips touching the OS clipboard.
    let mut in_flight_expired = text_paste("expired-remote-in-flight");
    in_flight_expired.id = 702;
    {
        let mut state = crate::concurrency::lock(&f.service.remote_write_state);
        state.in_flight_id = Some(702);
        state.in_flight_cancelled = false;
    }
    let write_lock_guard = f.service.write_lock.lock().await;
    let service_for_write = f.service.clone();
    let write_task = tokio::spawn(async move {
        service_for_write
            .try_write_remote_pasteboard(&in_flight_expired)
            .await
    });
    tokio::task::yield_now().await;

    // Expiration clear runs while `write_prepared` is blocked on `write_lock`: flags cancellation
    // and then waits for `write_lock`.
    let service_for_clear = f.service.clone();
    let clear_task =
        tokio::spawn(async move { service_for_clear.clear_if_matches_paste_ids(&[702]).await });
    tokio::task::yield_now().await;
    drop(write_lock_guard);

    let wrote = write_task.await.unwrap();
    let clear_attempt = clear_task.await.unwrap();
    assert!(
        !wrote,
        "cancelled in-flight remote write must not write expired text to the OS clipboard"
    );
    assert_eq!(clear_attempt, ClearClipboardAttempt::NotMatchedOrChanged);
    assert!(f.pasteboard.state.lock().unwrap().contents.is_none());
    assert_eq!(f.pasteboard.state.lock().unwrap().change_count, 0);
}

#[tokio::test]
async fn clear_if_matches_cancels_or_clears_in_flight_expired_local_write() {
    let f = fixture(RECORD_PRE_LAUNCH, "[]");

    // 1. In-flight local copy expires while waiting on `write_lock`: `clear_if_matches_paste_ids`
    //    marks the local copy cancelled so `try_write_pasteboard` skips touching the OS clipboard.
    let mut queued_local = text_paste("expired-local-waiting");
    queued_local.id = 703;
    let write_lock_guard = f.service.write_lock.lock().await;
    let service_for_write = f.service.clone();
    let write_task = tokio::spawn(async move {
        service_for_write
            .try_write_pasteboard(&queued_local, true, None)
            .await
    });
    // Wait until the local write is registered in `local_write_state`.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !crate::concurrency::lock(&f.service.local_write_state)
        .in_flight
        .iter()
        .any(|entry| entry.paste_id == 703)
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for local write registration"
        );
        tokio::task::yield_now().await;
    }

    let service_for_clear = f.service.clone();
    let clear_task =
        tokio::spawn(async move { service_for_clear.clear_if_matches_paste_ids(&[703]).await });
    let deadline = Instant::now() + Duration::from_secs(2);
    while !crate::concurrency::lock(&f.service.local_write_state)
        .in_flight
        .iter()
        .any(|entry| entry.paste_id == 703 && entry.cancelled)
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for local write cancellation"
        );
        tokio::task::yield_now().await;
    }
    drop(write_lock_guard);

    let wrote = write_task.await.unwrap();
    let clear_attempt = clear_task.await.unwrap();
    assert!(
        !wrote,
        "cancelled in-flight local copy must not write expired text to the OS clipboard"
    );
    assert_eq!(clear_attempt, ClearClipboardAttempt::NotMatchedOrChanged);
    assert!(f.pasteboard.state.lock().unwrap().contents.is_none());
    assert_eq!(f.pasteboard.state.lock().unwrap().change_count, 0);

    // 2. In-flight local copy has already entered the blocking OS clipboard `write()` (holding
    //    `write_lock` before `current_paste` is updated) when the paste expires:
    //    `clear_if_matches_paste_ids` must wait on `write_lock`, recheck the newly recorded
    //    `(change_count, paste_id)`, and clear the OS clipboard immediately afterward.
    let mut blocking_local = text_paste("expired-local-blocking");
    blocking_local.id = 704;
    let (enter_tx, enter_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    f.pasteboard.state.lock().unwrap().block_write_once = Some((enter_tx, release_rx));

    let service_for_write = f.service.clone();
    let write_task = tokio::spawn(async move {
        service_for_write
            .try_write_pasteboard(&blocking_local, true, None)
            .await
    });
    tokio::task::spawn_blocking(move || enter_rx.recv_timeout(Duration::from_secs(2)))
        .await
        .unwrap()
        .expect("timed out waiting for blocking OS clipboard write to start");

    let service_for_clear = f.service.clone();
    let clear_task =
        tokio::spawn(async move { service_for_clear.clear_if_matches_paste_ids(&[704]).await });
    let deadline = Instant::now() + Duration::from_secs(2);
    while !crate::concurrency::lock(&f.service.local_write_state)
        .in_flight
        .iter()
        .any(|entry| entry.paste_id == 704 && entry.cancelled)
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for blocking local write cancellation"
        );
        tokio::task::yield_now().await;
    }
    // `clear_if_matches_paste_ids` must NOT have returned early while the OS write is in flight.
    tokio::task::yield_now().await;
    assert!(
        !clear_task.is_finished(),
        "expiration clear must wait for an already-executing local OS clipboard write"
    );

    release_tx.send(()).unwrap();
    let wrote = write_task.await.unwrap();
    let clear_attempt = clear_task.await.unwrap();
    assert!(wrote);
    assert_eq!(clear_attempt, ClearClipboardAttempt::Cleared);
    assert!(
        f.pasteboard.state.lock().unwrap().contents.is_none(),
        "OS clipboard must be cleared after a blocking local copy of an expired text finishes"
    );
    assert_eq!(*crate::concurrency::lock(&f.service.current_paste), None);
    assert!(
        crate::concurrency::lock(&f.service.local_write_state)
            .in_flight
            .is_empty(),
        "in-flight local write guard must clean up after completion"
    );
}

#[tokio::test]
async fn delayed_local_capture_completion_does_not_clobber_newer_write_current_paste() {
    let f = fixture(RECORD_PRE_LAUNCH, "[]");

    // 1. A local copy observed at change_count=5 finishes after a newer remote write advances
    //    `owner_change_count` and `current_paste` to (6, 802).
    f.service.change_count.store(5, Ordering::Release);
    *crate::concurrency::lock(&f.service.owner_change_count) = Some(6);
    *crate::concurrency::lock(&f.service.current_paste) = Some((6, 802));

    assert!(!PasteboardService::try_record_captured_current_paste(
        &f.service.change_count,
        &f.service.owner_change_count,
        &f.service.current_paste,
        5,
        801,
    ));
    assert_eq!(
        *crate::concurrency::lock(&f.service.current_paste),
        Some((6, 802)),
        "stale local capture must not overwrite newer remote write's current_paste binding"
    );

    // 2. A local copy observed at change_count=5 finishes after an expiration clear bumped
    //    `change_count` to 6 and cleared `owner_change_count`/`current_paste`.
    f.service.change_count.store(6, Ordering::Release);
    *crate::concurrency::lock(&f.service.owner_change_count) = None;
    *crate::concurrency::lock(&f.service.current_paste) = None;
    assert!(!PasteboardService::try_record_captured_current_paste(
        &f.service.change_count,
        &f.service.owner_change_count,
        &f.service.current_paste,
        5,
        801,
    ));
    assert_eq!(*crate::concurrency::lock(&f.service.current_paste), None);

    // 3. Uncontested capture at the active change_count=6 succeeds.
    assert!(PasteboardService::try_record_captured_current_paste(
        &f.service.change_count,
        &f.service.owner_change_count,
        &f.service.current_paste,
        6,
        803,
    ));
    assert_eq!(
        *crate::concurrency::lock(&f.service.current_paste),
        Some((6, 803))
    );
}
