//! End-to-end integration tests for `CliServer` over real local sockets and the `crosspaste`
//! CLI binary subprocess.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_app::app_lock::AppLock;
use crosspaste_app::bootstrap::{Bootstrap, SingleInstanceBootstrap};
use crosspaste_app::cli::api::{
    CLI_API_VERSION, CLI_ENDPOINT_FILE_NAME, CliConfigSetRequest, CliCopyRequest, CliCopyResponse,
    CliMessageDto, CliPairTokenDto, CliPasteDetailDto, CliPasteListDto, CliPasteSummaryDto,
    CliPasteUpdateRequest, CliStatusDto, CliTagCreateRequest, CliTagDto,
};
use crosspaste_app::config::AppConfig;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions};
use crosspaste_cli::discovery::{AppLiveness, CliConfigReader, probe_liveness, read_endpoint_file};
use crosspaste_cli::transport::{CliClient, CliClientError};
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_platform::pasteboard::{
    ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource,
};

struct MockPasteboard {
    change_count: Mutex<i64>,
    last_written: Mutex<Option<PasteboardContents>>,
}

impl MockPasteboard {
    fn new() -> Self {
        Self {
            change_count: Mutex::new(1),
            last_written: Mutex::new(None),
        }
    }
}

impl Pasteboard for MockPasteboard {
    fn change_count(&self) -> i64 {
        *self.change_count.lock().unwrap()
    }

    fn change(&self, _known: i64) -> PasteboardChange {
        PasteboardChange {
            change_count: self.change_count(),
            remote: RemoteSource::Local,
            from_crosspaste: true,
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

    fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
        *self.last_written.lock().unwrap() = Some(contents.clone());
        let mut count = self.change_count.lock().unwrap();
        *count += 1;
        Some(*count)
    }
}

fn start_isolated_host(
    dir: &Path,
    mode: LaunchMode,
    pasteboard: Option<Arc<dyn Pasteboard>>,
) -> ServiceHost {
    start_isolated_host_with_id(dir, mode, pasteboard, "cli-e2e-instance")
}

fn start_isolated_host_with_id(
    dir: &Path,
    mode: LaunchMode,
    pasteboard: Option<Arc<dyn Pasteboard>>,
    app_instance_id: &str,
) -> ServiceHost {
    let mut app_lock = AppLock::new(dir);
    let state = app_lock.acquire_lock();
    assert!(state.acquired_lock);
    let mut config = AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.general.enable_auto_start_up = false;
    config.general.enable_url_preview = false;
    let bootstrap = Bootstrap {
        user_dir: dir.to_path_buf(),
        data_dir: dir.to_path_buf(),
        app_instance_id: app_instance_id.into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config,
        state: crosspaste_app::state::AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch);
    ServiceHost::start_with_options(
        mode,
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard,
            allow_storage_migration: false,
        },
    )
    .expect("ServiceHost should start with CliServer")
}

#[test]
fn cli_server_full_lifecycle_and_api_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let mock_pb = Arc::new(MockPasteboard::new());
    let mut host = start_isolated_host(dir.path(), LaunchMode::Gui, Some(mock_pb.clone()));

    let endpoint_path = dir.path().join(CLI_ENDPOINT_FILE_NAME);
    assert!(
        endpoint_path.exists(),
        "cli-endpoint.json must be written on start"
    );
    let endpoint = read_endpoint_file(&endpoint_path).expect("valid cli-endpoint.json");
    assert_eq!(endpoint.api_version, CLI_API_VERSION);
    assert_eq!(endpoint.app_instance_id, "cli-e2e-instance");

    let client = CliClient::new(endpoint.clone());

    host.block_on(async {
        // 1. Liveness probe & status
        let mut reader = CliConfigReader::new_with_dir(dir.path().to_path_buf(), true);
        assert_eq!(probe_liveness(&mut reader).await, AppLiveness::Running);

        let status: CliStatusDto = client.get_json("/cli/status", None).await.unwrap();
        assert_eq!(status.app_instance_id, "cli-e2e-instance");
        assert_eq!(status.api_version, CLI_API_VERSION);
        assert_eq!(status.paste_count, 0);

        // 2. Copy -> Latest -> By ID -> Copy-by-ID
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "hello crosspaste cli".into(),
        })
        .unwrap();
        let created: CliCopyResponse = client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();
        assert!(created.id > 0);
        assert!(mock_pb.last_written.lock().unwrap().is_some());

        let latest: CliPasteDetailDto = client
            .get_json("/cli/paste/latest?includeRaw=true", None)
            .await
            .unwrap();
        assert_eq!(latest.id, created.id);
        assert_eq!(latest.type_name, "text");
        assert_eq!(latest.source.as_deref(), Some("CLI"));
        assert_eq!(latest.content.as_deref(), Some("hello crosspaste cli"));
        assert_eq!(latest.raw_content.as_deref(), Some("hello crosspaste cli"));

        let recopy: CliMessageDto = client
            .post_json(&format!("/cli/paste/{}/copy", created.id), "", None)
            .await
            .unwrap();
        assert!(recopy.message.contains(&created.id.to_string()));

        // 3. In-place CAS edit: valid update + stale hash conflict
        let update_body = serde_json::to_string(&CliPasteUpdateRequest {
            content: "edited cli text".into(),
            expected_hash: latest.hash.clone(),
        })
        .unwrap();
        let updated: CliMessageDto = client
            .put_json(&format!("/cli/paste/{}", created.id), &update_body, None)
            .await
            .unwrap();
        assert!(updated.message.contains("updated"));

        let conflict = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{}", created.id), &update_body, None)
            .await
            .unwrap_err();
        assert!(matches!(conflict, CliClientError::Http { status: 409, .. }));

        // 4. Tags CRUD + History filtering
        let tag_body = serde_json::to_string(&CliTagCreateRequest {
            name: "Work".into(),
        })
        .unwrap();
        let tag: CliTagDto = client
            .post_json("/cli/tags", &tag_body, None)
            .await
            .unwrap();
        assert_eq!(tag.name, "Work");

        let tags: Vec<CliTagDto> = client.get_json("/cli/tags", None).await.unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].id, tag.id);

        let history: CliPasteListDto = client
            .get_json(
                "/cli/history?q=edited&type=text&type=link&sort=newest",
                None,
            )
            .await
            .unwrap();
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items[0].id, created.id);
        assert_eq!(history.items[0].preview, "edited cli text");

        let tag_deleted: CliMessageDto = client
            .delete_json(&format!("/cli/tags/{}", tag.id), None)
            .await
            .unwrap();
        assert!(tag_deleted.message.contains("deleted"));

        // 5. Config read + update (canonical + legacy alias) + blocked key rejection
        let cfg: serde_json::Value = client.get_json("/cli/config", None).await.unwrap();
        assert_eq!(cfg["schemaVersion"], serde_json::json!(2));
        assert!(cfg["sync"]["enableEncryptSync"].is_boolean());

        let set_ok = serde_json::to_string(&CliConfigSetRequest {
            key: "enableEncryptSync".into(),
            value: "true".into(),
        })
        .unwrap();
        let set_resp: CliMessageDto = client.put_json("/cli/config", &set_ok, None).await.unwrap();
        assert!(set_resp.message.contains("sync.enableEncryptSync"));
        assert!(set_resp.message.contains("enableEncryptSync"));

        let set_canonical = serde_json::to_string(&CliConfigSetRequest {
            key: "appearance.themeMode".into(),
            value: "dark".into(),
        })
        .unwrap();
        let set_canonical_resp: CliMessageDto = client
            .put_json("/cli/config", &set_canonical, None)
            .await
            .unwrap();
        assert!(set_canonical_resp.message.contains("appearance.themeMode"));

        for blocked_key in ["port", "sync.port"] {
            let blocked = serde_json::to_string(&CliConfigSetRequest {
                key: blocked_key.into(),
                value: "12345".into(),
            })
            .unwrap();
            let blocked_err = client
                .put_json::<CliMessageDto>("/cli/config", &blocked, None)
                .await
                .unwrap_err();
            assert!(matches!(
                blocked_err,
                CliClientError::Http { status: 400, .. }
            ));
        }

        // 6. Pairing token endpoint + acceptance window arming
        let token_snap: CliPairTokenDto = client
            .get_json("/cli/pair/token?arm=start", None)
            .await
            .unwrap();
        assert!(token_snap.requests.is_empty());

        // 7. Delete paste + 404 on second delete
        let del: CliMessageDto = client
            .delete_json(&format!("/cli/paste/{}", created.id), None)
            .await
            .unwrap();
        assert!(del.message.contains("deleted"));
        let del_again = client
            .delete_json::<CliMessageDto>(&format!("/cli/paste/{}", created.id), None)
            .await
            .unwrap_err();
        assert!(matches!(
            del_again,
            CliClientError::Http { status: 404, .. }
        ));
    });

    assert!(
        host.app()
            .unwrap()
            .pairing_protocol_v3_service()
            .acceptance_window()
            .is_open(),
        "GET /cli/pair/token?arm=start must open the v3 acceptance window"
    );

    // Shutdown removes endpoint file and socket.
    let socket_path = endpoint.socket_path.clone();
    host.shutdown();
    assert!(!endpoint_path.exists());
    if !socket_path.starts_with("tcp://") {
        assert!(!Path::new(&socket_path).exists());
    }
}

#[test]
fn headless_mode_refuses_paste_copy_by_id_with_501() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    host.block_on(async {
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "headless paste".into(),
        })
        .unwrap();
        let created: CliCopyResponse = client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();

        let err = client
            .post_json::<CliMessageDto>(&format!("/cli/paste/{}/copy", created.id), "", None)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            CliClientError::Http {
                status: 501,
                has_server_message: true,
                ..
            }
        ));
    });

    host.shutdown();
}

#[test]
fn watch_streams_new_arrivals_without_replaying_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();

    // Seed baseline paste before watch subscribes.
    let dao = host.app().unwrap().paste_dao().clone();
    let baseline_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "baseline before watch".into(),
        None,
    ));
    let _baseline_id = dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "cli-e2e-instance".into(),
                paste_type: PasteType::TEXT.code,
                paste_appear_item: Some(baseline_item.clone()),
                paste_collection: PasteCollection::default(),
                hash: baseline_item.hash().to_owned(),
                size: baseline_item.size(),
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    host.block_on(async {
        let watch_client = CliClient::new(endpoint.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let watch_task = tokio::spawn(async move {
            let _ = watch_client
                .stream_lines("/cli/watch", |line| {
                    let _ = tx.send(line);
                })
                .await;
        });

        // Give the watch handler a moment to capture its baseline snapshot.
        tokio::time::sleep(Duration::from_millis(150)).await;

        let post_client = CliClient::new(endpoint.clone());
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "fresh watch arrival".into(),
        })
        .unwrap();
        let created: CliCopyResponse = post_client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();

        let line = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watch event should arrive promptly")
            .expect("watch channel open");
        let summary: CliPasteSummaryDto = serde_json::from_str(&line).unwrap();
        assert_eq!(summary.id, created.id);
        assert_eq!(summary.preview, "fresh watch arrival");

        watch_task.abort();
    });

    host.shutdown();
}

#[test]
fn cli_binary_commands_work_against_running_host_and_stopped_status_exits_3() {
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();

    // 1. Version works offline.
    let ver = Command::new(bin)
        .args(["--json", "version"])
        .output()
        .unwrap();
    assert!(ver.status.success());
    let ver_json: serde_json::Value = serde_json::from_slice(&ver.stdout).unwrap();
    assert!(
        ver_json["cliVersion"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );

    // 2. Status when not running exits with code 3.
    let stopped = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), Some(3));
    let stopped_json: serde_json::Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(stopped_json["running"], false);
    assert_eq!(stopped_json["state"], "not_running");

    // 3. Start host, exercise copy (arg + implicit stdin pipe), paste, history, tags, delete.
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);

    let running = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert!(running.status.success());
    let running_json: serde_json::Value = serde_json::from_slice(&running.stdout).unwrap();
    assert_eq!(running_json["running"], true);
    assert_eq!(running_json["appInstanceId"], "cli-e2e-instance");

    // Implicit piped copy (`echo ... | crosspaste`).
    let mut pipe_child = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    pipe_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"piped from stdin")
        .unwrap();
    let pipe_out = pipe_child.wait_with_output().unwrap();
    assert!(
        pipe_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );
    let copied: CliCopyResponse = serde_json::from_slice(&pipe_out.stdout).unwrap();

    // Alias `p -r --no-newline` reproduces bytes verbatim.
    let pasted = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["p", "-r", "--no-newline"])
        .output()
        .unwrap();
    assert!(pasted.status.success());
    assert_eq!(pasted.stdout, b"piped from stdin");

    // Alias `h --format id` returns the created paste ID.
    let hist = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["h", "--format", "id"])
        .output()
        .unwrap();
    assert!(hist.status.success());
    assert_eq!(
        String::from_utf8_lossy(&hist.stdout).trim(),
        copied.id.to_string()
    );

    // Delete by ID.
    let del = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["delete", &copied.id.to_string()])
        .output()
        .unwrap();
    assert!(del.status.success());

    host.shutdown();
}

#[test]
fn tcp_loopback_auth_token_is_enforced_by_server_and_sent_by_client() {
    use crosspaste_app::cli::CliEndpoint;
    use crosspaste_app::cli::routing::cli_router_with_auth;

    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let router_state = host.app().unwrap().cli_server().router_state();
    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned();

    host.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = cli_router_with_auth(router_state, Some(secret.clone()));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let make_endpoint = |auth_token: Option<String>| CliEndpoint {
            pid: i64::from(std::process::id()),
            socket_path: format!("tcp://127.0.0.1:{port}"),
            api_version: CLI_API_VERSION,
            app_instance_id: "cli-e2e-instance".into(),
            auth_token,
        };

        // Missing token -> 401.
        let unauth = CliClient::new(make_endpoint(None));
        let err = unauth
            .get_json::<CliStatusDto>("/cli/status", None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 401, .. }));

        // Wrong token -> 401 (both unary and streaming watch).
        let wrong = CliClient::new(make_endpoint(Some("wrong-token".into())));
        let err = wrong
            .get_json::<CliStatusDto>("/cli/status", None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 401, .. }));
        let watch_err = wrong.stream_lines("/cli/watch", |_| {}).await.unwrap_err();
        assert!(matches!(
            watch_err,
            CliClientError::Http { status: 401, .. }
        ));

        // Valid token -> 200 OK.
        let authed = CliClient::new(make_endpoint(Some(secret)));
        let status: CliStatusDto = authed.get_json("/cli/status", None).await.unwrap();
        assert_eq!(status.app_instance_id, "cli-e2e-instance");

        server_task.abort();
    });

    host.shutdown();
}

#[test]
fn copy_and_edit_accept_payloads_above_2mib_and_reject_oversized_with_413() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    host.block_on(async {
        // 3 MiB exceeds Axum's 2 MiB default extractor limit, but is within default 8 MiB config.
        let big_text = "a".repeat(3 * 1024 * 1024);
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: big_text.clone(),
        })
        .unwrap();
        let created: CliCopyResponse = client
            .post_json("/cli/copy", &copy_body, Some(Duration::from_secs(15)))
            .await
            .expect("3 MiB copy should succeed under default 8 MiB limit");

        let detail: CliPasteDetailDto = client
            .get_json(
                &format!("/cli/paste/{}?includeRaw=true", created.id),
                Some(Duration::from_secs(15)),
            )
            .await
            .unwrap();
        assert_eq!(detail.raw_content.as_deref(), Some(big_text.as_str()));

        // Edit to another 3 MiB payload must also bypass the 2 MiB default body limit.
        let big_edited = "b".repeat(3 * 1024 * 1024);
        let edit_body = serde_json::to_string(&CliPasteUpdateRequest {
            content: big_edited,
            expected_hash: detail.hash,
        })
        .unwrap();
        let updated: CliMessageDto = client
            .put_json(
                &format!("/cli/paste/{}", created.id),
                &edit_body,
                Some(Duration::from_secs(15)),
            )
            .await
            .expect("3 MiB edit should succeed under default 8 MiB limit");
        assert!(updated.message.contains("updated"));

        // 9 MiB exceeds the default 8 MiB non-file limit and must return 413.
        let too_big = "x".repeat(9 * 1024 * 1024);
        let too_big_body = serde_json::to_string(&CliCopyRequest { text: too_big }).unwrap();
        let err = client
            .post_json::<CliCopyResponse>("/cli/copy", &too_big_body, Some(Duration::from_secs(15)))
            .await
            .unwrap_err();
        assert!(
            matches!(err, CliClientError::Http { status: 413, .. }),
            "expected 413 for 9 MiB copy, got {err:?}"
        );
    });

    host.shutdown();
}

#[test]
fn config_set_validates_ranges_and_rejects_headless_autostart() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    host.block_on(async {
        let invalid_cases = [
            ("maxStorage", "0"),
            ("storage.thresholdCleanup.maxStorageMib", "-1"),
            ("maxStorage", "100"),
            ("cleanupPercentage", "5"),
            ("storage.thresholdCleanup.cleanupPercentage", "80"),
            ("searchWindowHeight", "100"),
            ("desktop.searchWindowHeight", "600"),
            ("imageCleanTimeIndex", "-1"),
            ("storage.expirationCleanup.imageCleanTimeIndex", "99"),
            ("fileCleanTimeIndex", "99"),
            ("maxNonFilePasteSize", "0"),
            ("maxBackupFileSize", "-5"),
            ("pastePanelButtonSize", "huge"),
            ("proxyType", "FTP"),
            ("appearance.themeMode", "neon"),
            ("enableAutoStartUp", "true"),
            ("general.enableAutoStartUp", "true"),
        ];

        for (key, value) in invalid_cases {
            let body = serde_json::to_string(&CliConfigSetRequest {
                key: key.into(),
                value: value.into(),
            })
            .unwrap();
            let err = client
                .put_json::<CliMessageDto>("/cli/config", &body, None)
                .await
                .unwrap_err();
            assert!(
                matches!(err, CliClientError::Http { status: 400, .. }),
                "expected 400 for {key}={value}, got {err:?}"
            );
            if key == "maxStorage" || key == "storage.thresholdCleanup.maxStorageMib" {
                assert!(
                    err.to_string().contains("storage.thresholdCleanup.enabled"),
                    "maxStorage error should mention storage.thresholdCleanup.enabled: {err}"
                );
            }
        }

        // Valid values within range succeed (both legacy aliases and canonical dotted paths).
        for (key, value) in [
            ("maxStorage", "512"),
            ("storage.thresholdCleanup.cleanupPercentage", "25"),
            ("desktop.searchWindowHeight", "360"),
            ("maxBackupFileSize", "0"),
            ("pastePanelButtonSize", "small"),
            ("proxyType", "socks"),
            ("appearance.themeMode", "light"),
        ] {
            let body = serde_json::to_string(&CliConfigSetRequest {
                key: key.into(),
                value: value.into(),
            })
            .unwrap();
            let resp: CliMessageDto = client.put_json("/cli/config", &body, None).await.unwrap();
            assert!(resp.message.contains(key));
        }

        let cfg: serde_json::Value = client.get_json("/cli/config", None).await.unwrap();
        assert_eq!(
            cfg["storage"]["thresholdCleanup"]["maxStorageMib"],
            serde_json::json!(512)
        );
        assert_eq!(
            cfg["storage"]["thresholdCleanup"]["cleanupPercentage"],
            serde_json::json!(25)
        );
        assert_eq!(cfg["sync"]["maxBackupFileSizeMib"], serde_json::json!(0));
        assert_eq!(cfg["proxy"]["type"], serde_json::json!("SOCKS"));
        assert_eq!(cfg["appearance"]["themeMode"], serde_json::json!("light"));
    });

    host.shutdown();
}

#[test]
fn paste_edit_succeeds_on_legacy_row_with_string_encoded_extra_info() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    let created_id = host
        .block_on(async {
            let copy_body = serde_json::to_string(&CliCopyRequest {
                text: "legacy row content".into(),
            })
            .unwrap();
            let created: CliCopyResponse = client
                .post_json("/cli/copy", &copy_body, None)
                .await
                .unwrap();
            created.id
        })
        .unwrap();

    // Rewrite pasteAppearItem in SQLite into Kotlin's legacy representation where `extraInfo`
    // is a JSON-encoded string rather than an object, with non-compact whitespace so re-serialized
    // canonical JSON would never match the stored column text.
    {
        let db = host.app().unwrap().database();
        let conn = db.connection();
        let raw_json: String = conn
            .query_row(
                &format!("SELECT pasteAppearItem FROM PasteDataEntity WHERE id = {created_id}"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut parsed: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        parsed.as_object_mut().unwrap().insert(
            "extraInfo".into(),
            serde_json::Value::String(r#"{"userEditName":"Legacy Label"}"#.into()),
        );
        let legacy_appear_json = serde_json::to_string_pretty(&parsed).unwrap();
        let sql = format!(
            "UPDATE PasteDataEntity SET pasteAppearItem = '{}' WHERE id = {created_id}",
            legacy_appear_json.replace('\'', "''")
        );
        let changed = conn.execute(&sql, []).unwrap();
        assert_eq!(changed, 1);
    }

    host.block_on(async {
        let detail: CliPasteDetailDto = client
            .get_json(&format!("/cli/paste/{created_id}?includeRaw=true"), None)
            .await
            .unwrap();
        assert_eq!(detail.raw_content.as_deref(), Some("legacy row content"));

        let update_body = serde_json::to_string(&CliPasteUpdateRequest {
            content: "updated legacy content".into(),
            expected_hash: detail.hash.clone(),
        })
        .unwrap();
        let resp: CliMessageDto = client
            .put_json(&format!("/cli/paste/{created_id}"), &update_body, None)
            .await
            .expect("raw-column CAS must succeed on legacy string-encoded extraInfo row");
        assert!(resp.message.contains("updated"));

        // Re-sending with the stale hash must still return 409 Conflict.
        let conflict = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{created_id}"), &update_body, None)
            .await
            .unwrap_err();
        assert!(matches!(conflict, CliClientError::Http { status: 409, .. }));
    });

    host.shutdown();
}

#[test]
fn cli_binary_discovers_isolated_instance_despite_custom_storage_path() {
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();
    let external_storage = tempfile::tempdir().unwrap();

    // Start a separate live instance in `external_storage` and point `dir/appConfig.json`
    // at `external_storage` as a custom `storagePath`.
    let mut other_host = start_isolated_host_with_id(
        external_storage.path(),
        LaunchMode::Headless,
        None,
        "other-live-instance",
    );

    std::fs::write(
        dir.path().join("appConfig.json"),
        serde_json::json!({
            "useDefaultStoragePath": false,
            "storagePath": external_storage.path().to_string_lossy(),
        })
        .to_string(),
    )
    .unwrap();

    // Before starting the isolated host in `dir`, CLI with `CROSSPASTE_USER_DATA_DIR=dir` must
    // report not_running (exit 3) rather than misrouting to `other-live-instance`.
    let stopped = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert_eq!(
        stopped.status.code(),
        Some(3),
        "isolated CLI must not connect to another instance at custom storagePath; stdout: {}",
        String::from_utf8_lossy(&stopped.stdout)
    );

    // Once the isolated host starts in `dir`, CLI must connect specifically to it in both debug
    // and release builds.
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);

    let running = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert!(
        running.status.success(),
        "isolated CLI should discover running host even when appConfig.json has custom storagePath; stderr: {}",
        String::from_utf8_lossy(&running.stderr)
    );
    let running_json: serde_json::Value = serde_json::from_slice(&running.stdout).unwrap();
    assert_eq!(running_json["running"], true);
    assert_eq!(running_json["appInstanceId"], "cli-e2e-instance");

    host.shutdown();
    other_host.shutdown();
}

#[test]
fn token_cli_subcommand_handles_empty_json_and_wait_timeout() {
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);

    // One-shot `token` without active pairing -> exit 1 with guidance on stderr, empty stdout.
    let one_shot = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["token"])
        .output()
        .unwrap();
    assert_eq!(one_shot.status.code(), Some(1));
    assert!(one_shot.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&one_shot.stderr).contains("No pairing in progress"),
        "stderr: {}",
        String::from_utf8_lossy(&one_shot.stderr)
    );

    // `--json token` emits empty snapshot on stdout with exit code 1.
    let json_empty = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "token"])
        .output()
        .unwrap();
    assert_eq!(json_empty.status.code(), Some(1));
    let parsed: CliPairTokenDto = serde_json::from_slice(&json_empty.stdout).unwrap();
    assert!(parsed.requests.is_empty());

    // `token --wait --timeout 1` waits, arms v3 acceptance window, and exits 1 with timeout wording.
    let waited = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["token", "--wait", "--timeout", "1"])
        .output()
        .unwrap();
    assert_eq!(waited.status.code(), Some(1));
    assert!(waited.stdout.is_empty());
    let wait_stderr = String::from_utf8_lossy(&waited.stderr);
    assert!(wait_stderr.contains("Waiting for a pairing request"));
    assert!(wait_stderr.contains("No pairing request arrived within 1s."));
    assert!(
        host.app()
            .unwrap()
            .pairing_protocol_v3_service()
            .acceptance_window()
            .is_open(),
        "token --wait must open the v3 acceptance window"
    );

    // `--timeout 0` is rejected with exit 2.
    let invalid_timeout = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["token", "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(invalid_timeout.status.code(), Some(2));

    host.shutdown();
}

#[test]
fn token_wait_honors_user_timeout_beyond_default_5s_transport_timeout() {
    use crosspaste_app::cli::CliEndpoint;
    use crosspaste_app::cli::api::{CliPairRequestDto, pair_credential};

    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();

    let (port, server_task) = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = axum::Router::new()
            .route(
                "/cli/status",
                axum::routing::get(|| async {
                    axum::Json(CliStatusDto {
                        app_version: "3.0.0".into(),
                        app_instance_id: "slow-token-server".into(),
                        api_version: CLI_API_VERSION,
                        port: 0,
                        pasteboard_listening: false,
                        device_count: 0,
                        paste_count: 0,
                    })
                }),
            )
            .route(
                "/cli/pair/token",
                axum::routing::get(|| async {
                    // Delay 6s (> 5s default HTTP transport timeout).
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    axum::Json(CliPairTokenDto {
                        requests: vec![CliPairRequestDto {
                            app_instance_id: "peer-slow".into(),
                            device_name: Some("SlowPeer".into()),
                            token: "654321".into(),
                            credential_type: pair_credential::V3_PIN.into(),
                            pin_expires_at: Some(9_999),
                            token_generation: Some(1),
                        }],
                    })
                }),
            );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, task)
    });

    let endpoint = CliEndpoint {
        pid: i64::from(std::process::id()),
        socket_path: format!("tcp://127.0.0.1:{port}"),
        api_version: CLI_API_VERSION,
        app_instance_id: "slow-token-server".into(),
        auth_token: None,
    };
    std::fs::write(
        dir.path().join(CLI_ENDPOINT_FILE_NAME),
        serde_json::to_string(&endpoint).unwrap(),
    )
    .unwrap();

    // 1. Timeout 1s < 6s delay: must exit 1 and still print an empty JSON snapshot on stdout.
    let timed_out = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "token", "--wait", "--timeout", "1"])
        .output()
        .unwrap();
    assert_eq!(timed_out.status.code(), Some(1));
    let empty_snap: CliPairTokenDto = serde_json::from_slice(&timed_out.stdout)
        .expect("timed-out --json token --wait must still print an empty snapshot to stdout");
    assert!(empty_snap.requests.is_empty());

    // 2. Timeout 8s > 6s delay (> 5s default HTTP timeout): must wait and return the token.
    let succeeded = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "token", "--wait", "--timeout", "8"])
        .output()
        .unwrap();
    assert!(
        succeeded.status.success(),
        "expected success within 8s budget; stderr: {}",
        String::from_utf8_lossy(&succeeded.stderr)
    );
    let snap: CliPairTokenDto = serde_json::from_slice(&succeeded.stdout).unwrap();
    assert_eq!(snap.requests.len(), 1);
    assert_eq!(snap.requests[0].token, "654321");

    server_task.abort();
}

#[test]
fn pick_cli_rejects_non_interactive_streams_with_fzf_hint() {
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["pick"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pick requires an interactive terminal"));
    assert!(stderr.contains("fzf"));
}

#[cfg(unix)]
mod unix_pty_e2e {
    use super::*;
    use std::io::Write;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::time::Instant;

    use crosspaste_core::paste::FilesPasteItem;

    struct PtyChild {
        master: OwnedFd,
        child: std::process::Child,
        output: Vec<u8>,
    }

    impl PtyChild {
        fn spawn(bin: &str, args: &[&str], envs: &[(&str, &str)], cols: u16, rows: u16) -> Self {
            let mut master_fd: libc::c_int = -1;
            let mut slave_fd: libc::c_int = -1;
            #[cfg(target_os = "linux")]
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            #[cfg(not(target_os = "linux"))]
            let mut ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let rc = unsafe {
                libc::openpty(
                    &mut master_fd,
                    &mut slave_fd,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    #[cfg(target_os = "linux")]
                    &raw const ws,
                    #[cfg(not(target_os = "linux"))]
                    &raw mut ws,
                )
            };
            assert_eq!(rc, 0, "openpty failed");
            let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
            let slave_in = unsafe { OwnedFd::from_raw_fd(slave_fd) };
            let slave_out = slave_in.try_clone().unwrap();
            let slave_err = slave_in.try_clone().unwrap();

            let mut cmd = Command::new(bin);
            cmd.args(args)
                .stdin(Stdio::from(slave_in))
                .stdout(Stdio::from(slave_out))
                .stderr(Stdio::from(slave_err))
                .env_remove("TMUX")
                .env_remove("KITTY_WINDOW_ID")
                .env_remove("TERM_PROGRAM")
                .env_remove("WT_SESSION")
                .env("TERM", "xterm-256color");
            for (k, v) in envs {
                cmd.env(k, v);
            }
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            let child = cmd.spawn().expect("spawn pty child");
            Self {
                master,
                child,
                output: Vec::new(),
            }
        }

        fn send(&self, bytes: &[u8]) {
            let mut written = 0;
            while written < bytes.len() {
                let n = unsafe {
                    libc::write(
                        std::os::fd::AsRawFd::as_raw_fd(&self.master),
                        bytes[written..].as_ptr().cast(),
                        bytes.len() - written,
                    )
                };
                assert!(n > 0, "pty write failed");
                written += n as usize;
            }
        }

        fn read_available(&mut self, timeout: Duration) {
            let fd = std::os::fd::AsRawFd::as_raw_fd(&self.master);
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis() as libc::c_int) };
            if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let mut buf = [0u8; 4096];
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n > 0 {
                    self.output.extend_from_slice(&buf[..n as usize]);
                }
            }
        }

        fn wait_for_output(&mut self, needle: &str, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if String::from_utf8_lossy(&self.output).contains(needle) {
                    return true;
                }
                self.read_available(Duration::from_millis(25));
            }
            String::from_utf8_lossy(&self.output).contains(needle)
        }

        fn wait_exit(mut self, timeout: Duration) -> (Option<i32>, String) {
            let deadline = Instant::now() + timeout;
            loop {
                self.read_available(Duration::from_millis(20));
                if let Some(status) = self.child.try_wait().unwrap() {
                    // Drain any trailing output written right before exit.
                    for _ in 0..5 {
                        self.read_available(Duration::from_millis(10));
                    }
                    return (
                        status.code(),
                        String::from_utf8_lossy(&self.output).into_owned(),
                    );
                }
                if Instant::now() >= deadline {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!(
                        "pty child timed out; output so far:\n{}",
                        String::from_utf8_lossy(&self.output)
                    );
                }
            }
        }
    }

    #[test]
    fn pick_cli_interactive_pty_supports_help_filters_fuzzy_copy_cancel_and_editor() {
        let bin = env!("CARGO_BIN_EXE_crosspaste");
        let dir = tempfile::tempdir().unwrap();
        let mock_pb = Arc::new(MockPasteboard::new());
        let mut host = start_isolated_host(dir.path(), LaunchMode::Gui, Some(mock_pb.clone()));
        let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
        let client = CliClient::new(endpoint);

        let hello_id = host
            .block_on(async {
                for text in ["docker compose up", "hello world"] {
                    let body =
                        serde_json::to_string(&CliCopyRequest { text: text.into() }).unwrap();
                    let _: CliCopyResponse =
                        client.post_json("/cli/copy", &body, None).await.unwrap();
                }
                let list: CliPasteListDto = client
                    .get_json("/cli/history?limit=10", None)
                    .await
                    .unwrap();
                list.items
                    .iter()
                    .find(|i| i.preview == "hello world")
                    .unwrap()
                    .id
            })
            .unwrap();

        let user_dir = dir.path().to_string_lossy().into_owned();

        // 1. Open pick -> ? help -> Esc closes help -> Ctrl-T type bar -> Esc closes bar -> Esc cancels (130)
        let mut pty = PtyChild::spawn(
            bin,
            &["pick"],
            &[("CROSSPASTE_USER_DATA_DIR", &user_dir), ("NO_COLOR", "1")],
            80,
            32,
        );
        assert!(pty.wait_for_output("docker compose up", Duration::from_secs(5)));
        pty.send(b"?");
        assert!(pty.wait_for_output("ctrl-e", Duration::from_secs(3)));
        pty.send(b"\x1b");
        std::thread::sleep(Duration::from_millis(80));
        pty.send(b"\x14"); // Ctrl-T
        assert!(pty.wait_for_output("type ▸", Duration::from_secs(3)));
        pty.send(b"\x1b");
        std::thread::sleep(Duration::from_millis(80));
        pty.send(b"\x1b"); // Cancel
        let (code, output) = pty.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(130));
        assert!(output.contains("\x1b[?1049h"));
        assert!(output.contains("\x1b[?1049l"));

        // 2. Fuzzy filter "dock" + Enter copies matching paste (and 24-row terminal opens preview by default)
        let mut pty2 = PtyChild::spawn(
            bin,
            &["pick"],
            &[("CROSSPASTE_USER_DATA_DIR", &user_dir), ("NO_COLOR", "1")],
            80,
            24,
        );
        assert!(pty2.wait_for_output("docker compose up", Duration::from_secs(5)));
        assert!(pty2.wait_for_output("─ preview ", Duration::from_secs(3)));
        pty2.send(b"dock");
        std::thread::sleep(Duration::from_millis(120));
        pty2.send(b"\r");
        let (code, output) = pty2.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(0));
        assert!(output.contains("Copied #"), "output: {output}");

        // 3. Ctrl-E editor round-trip edits in place and returns to pick
        let editor_script = dir.path().join("fake-editor.sh");
        {
            let mut f = std::fs::File::create(&editor_script).unwrap();
            writeln!(f, "#!/bin/sh\nprintf ' edited' >> \"$1\"").unwrap();
        }
        std::fs::set_permissions(&editor_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let editor_str = editor_script.to_string_lossy().into_owned();

        let mut pty3 = PtyChild::spawn(
            bin,
            &["pick", "hello"],
            &[
                ("CROSSPASTE_USER_DATA_DIR", &user_dir),
                ("NO_COLOR", "1"),
                ("EDITOR", &editor_str),
                ("VISUAL", ""),
            ],
            80,
            24,
        );
        assert!(pty3.wait_for_output("hello world", Duration::from_secs(5)));
        pty3.send(b"\x05"); // Ctrl-E
        assert!(pty3.wait_for_output("hello world edited", Duration::from_secs(5)));
        pty3.send(b"\x03"); // Ctrl-C exits 130
        let (code, _) = pty3.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(130));

        let edited_detail: CliPasteDetailDto = host
            .block_on(async {
                client
                    .get_json(&format!("/cli/paste/{hello_id}?includeRaw=true"), None)
                    .await
                    .unwrap()
            })
            .unwrap();
        assert_eq!(
            edited_detail.raw_content.as_deref(),
            Some("hello world edited")
        );

        host.shutdown();
    }

    #[test]
    fn paste_cli_renders_inline_images_for_iterm_and_kitty_in_pty() {
        let bin = env!("CARGO_BIN_EXE_crosspaste");
        let dir = tempfile::tempdir().unwrap();
        let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);

        // Write a valid 1x1 PNG file and seed an Images paste pointing to it.
        let img_dir = dir.path().join("img-fixture");
        std::fs::create_dir_all(&img_dir).unwrap();
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
            0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        std::fs::write(img_dir.join("shot.png"), png_bytes).unwrap();

        let item = PasteItem::Images(FilesPasteItem {
            identifiers: vec!["public.png".into()],
            count: 1,
            hash: "img-e2e-hash".into(),
            size: png_bytes.len() as i64,
            base_path: Some(img_dir.to_string_lossy().into_owned()),
            file_info_tree_map: Default::default(),
            relative_path_list: vec!["shot.png".into()],
            extra_info: None,
        });
        let dao = host.app().unwrap().paste_dao().clone();
        dao.create_paste_data(
            &PasteData {
                app_instance_id: "cli-e2e-instance".into(),
                paste_type: PasteType::IMAGE.code,
                paste_appear_item: Some(item),
                paste_collection: PasteCollection::default(),
                hash: "img-e2e-hash".into(),
                size: png_bytes.len() as i64,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

        let user_dir = dir.path().to_string_lossy().into_owned();

        // iTerm2 inline image
        let pty_iterm = PtyChild::spawn(
            bin,
            &["paste"],
            &[
                ("CROSSPASTE_USER_DATA_DIR", &user_dir),
                ("TERM_PROGRAM", "iTerm.app"),
            ],
            80,
            24,
        );
        let (code, iterm_out) = pty_iterm.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(0));
        assert!(
            iterm_out.contains("\x1b]1337;File=inline=1;"),
            "iterm output: {iterm_out:?}"
        );

        // Kitty inline image
        let pty_kitty = PtyChild::spawn(
            bin,
            &["paste"],
            &[
                ("CROSSPASTE_USER_DATA_DIR", &user_dir),
                ("TERM", "xterm-kitty"),
            ],
            80,
            24,
        );
        let (code, kitty_out) = pty_kitty.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(0));
        assert!(
            kitty_out.contains("\x1b_Ga=T,f=100,m=0;"),
            "kitty output: {kitty_out:?}"
        );

        host.shutdown();
    }
}
