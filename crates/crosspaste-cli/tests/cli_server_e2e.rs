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
            register_native_messaging_host: false,
            pasteboard,
            allow_storage_migration: false,
            init_logging: false,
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

    static PTY_SPAWN_LOCK: Mutex<()> = Mutex::new(());

    impl PtyChild {
        fn spawn(bin: &str, args: &[&str], envs: &[(&str, &str)], cols: u16, rows: u16) -> Self {
            // Serialize `openpty` + `fork`/`exec` and mark PTY fds `FD_CLOEXEC` so concurrent
            // test threads cannot inherit each other's master/slave descriptors across `fork()`.
            let _spawn_guard = PTY_SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
            unsafe {
                let _ = libc::fcntl(master_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                let _ = libc::fcntl(slave_fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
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

    #[test]
    fn pair_cli_address_flag_and_positional_route_through_running_daemon() {
        use crosspaste_app::cli::CliEndpoint;
        use crosspaste_app::cli::api::{
            CliPairInitiateRequest, CliPairSessionDto, CliPairSubmitRequest, CliPairSubmitResultDto,
        };

        let bin = env!("CARGO_BIN_EXE_crosspaste");
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let seen_addresses = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_for_route = seen_addresses.clone();

        let (port, server_task) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new()
                .route(
                    "/cli/status",
                    axum::routing::get(|| async {
                        axum::Json(CliStatusDto {
                            app_version: "3.0.0".into(),
                            app_instance_id: "pair-mock-daemon".into(),
                            api_version: CLI_API_VERSION,
                            port: 13129,
                            pasteboard_listening: false,
                            device_count: 0,
                            paste_count: 0,
                        })
                    }),
                )
                .route(
                    "/cli/pair/initiate",
                    axum::routing::post(
                        move |axum::Json(req): axum::Json<CliPairInitiateRequest>| {
                            let seen = seen_for_route.clone();
                            async move {
                                assert!(req.app_instance_id.is_none());
                                let addr = req.address.expect("address must be sent");
                                seen.lock().unwrap().push(addr);
                                axum::Json(CliPairSessionDto {
                                    session_id: "sess-manual-1".into(),
                                    app_instance_id: "remote-peer-1".into(),
                                    device_name: "Remote\x1b[31mServer".into(),
                                    credential_type: "V3_PIN".into(),
                                    peer_fingerprint: Some("ABCD-1234".into()),
                                    pin_expires_at: None,
                                })
                            }
                        },
                    ),
                )
                .route(
                    "/cli/pair/submit",
                    axum::routing::post(
                        |axum::Json(req): axum::Json<CliPairSubmitRequest>| async move {
                            assert_eq!(req.session_id, "sess-manual-1");
                            assert_eq!(req.code, "123456");
                            axum::Json(CliPairSubmitResultDto {
                                paired: true,
                                retryable: false,
                                message: "Paired with Remote\x1b[31mServer.".into(),
                            })
                        },
                    ),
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
            app_instance_id: "pair-mock-daemon".into(),
            auth_token: None,
        };
        std::fs::write(
            dir.path().join(CLI_ENDPOINT_FILE_NAME),
            serde_json::to_string(&endpoint).unwrap(),
        )
        .unwrap();
        let user_dir = dir.path().to_string_lossy().into_owned();

        // 1. `--address host:port` routes through running daemon and sanitizes untrusted peer name.
        let mut pty_flag = PtyChild::spawn(
            bin,
            &["pair", "--address", "10.20.0.5:13200"],
            &[("CROSSPASTE_USER_DATA_DIR", &user_dir), ("NO_COLOR", "1")],
            80,
            24,
        );
        assert!(pty_flag.wait_for_output("Enter the PIN", Duration::from_secs(5)));
        pty_flag.send(b"123456\r");
        let (code, output) = pty_flag.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(0), "output: {output:?}");
        assert!(
            output.contains("Paired with Remote[31mServer."),
            "output: {output:?}"
        );
        assert!(
            !output.contains("\x1b[31m"),
            "ANSI escape from peer name must be stripped: {output:?}"
        );

        // 2. Positional `crosspaste pair <host[:port]>` also routes through running daemon.
        let mut pty_pos = PtyChild::spawn(
            bin,
            &["pair", "ubuntu.orb.local"],
            &[("CROSSPASTE_USER_DATA_DIR", &user_dir), ("NO_COLOR", "1")],
            80,
            24,
        );
        assert!(pty_pos.wait_for_output("Enter the PIN", Duration::from_secs(5)));
        pty_pos.send(b"123456\r");
        let (code, output) = pty_pos.wait_exit(Duration::from_secs(5));
        assert_eq!(code, Some(0), "output: {output:?}");

        assert_eq!(
            seen_addresses.lock().unwrap().as_slice(),
            &["10.20.0.5:13200", "ubuntu.orb.local"]
        );

        server_task.abort();
    }
}

#[test]
fn devices_add_and_pair_address_cli_validation_and_old_daemon_handling() {
    use crosspaste_app::cli::CliEndpoint;
    use crosspaste_app::cli::api::CliDeviceAddResultDto;

    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();

    // 1. Invalid address syntax fails locally with exit code 2 (without needing a running daemon).
    for args in [
        vec!["devices", "add", "192.168.1.1:0"],
        vec!["devices", "add", "http://192.168.1.1:13129"],
        vec!["devices", "add", "[::1]:13129"],
        vec!["pair", "--address", "192.168.1.1:99999"],
        vec!["pair", "http://bad.local"],
    ] {
        let out = Command::new(bin)
            .env("CROSSPASTE_USER_DATA_DIR", dir.path())
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected usage error for {args:?}; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. Valid `pair --address` or `pair <host>` without TTY exits 2 (requires interactive terminal).
    for args in [
        vec!["pair", "--address", "192.168.1.20"],
        vec!["pair", "192.168.1.20:13129"],
    ] {
        let out = Command::new(bin)
            .env("CROSSPASTE_USER_DATA_DIR", dir.path())
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("interactive terminal"),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 3. Running an old API v3 daemon produces a clean upgrade message on `devices add`.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (v3_port, v3_task) = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = axum::Router::new().route(
            "/cli/status",
            axum::routing::get(|| async {
                axum::Json(CliStatusDto {
                    app_version: "2.4.0".into(),
                    app_instance_id: "old-v3-daemon".into(),
                    api_version: 3,
                    port: 13129,
                    pasteboard_listening: false,
                    device_count: 0,
                    paste_count: 0,
                })
            }),
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, task)
    });
    let v3_endpoint = CliEndpoint {
        pid: i64::from(std::process::id()),
        socket_path: format!("tcp://127.0.0.1:{v3_port}"),
        api_version: 3,
        app_instance_id: "old-v3-daemon".into(),
        auth_token: None,
    };
    std::fs::write(
        dir.path().join(CLI_ENDPOINT_FILE_NAME),
        serde_json::to_string(&v3_endpoint).unwrap(),
    )
    .unwrap();
    let old_add = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["devices", "add", "10.20.0.5:13129"])
        .output()
        .unwrap();
    assert_eq!(old_add.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&old_add.stderr).contains("too old"),
        "stderr: {}",
        String::from_utf8_lossy(&old_add.stderr)
    );
    v3_task.abort();

    // 4. `devices add` against a live v4 mock daemon prints sanitized output and valid `--json`.
    let (v4_port, v4_task) = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = axum::Router::new()
            .route(
                "/cli/status",
                axum::routing::get(|| async {
                    axum::Json(CliStatusDto {
                        app_version: "3.0.0".into(),
                        app_instance_id: "v4-daemon".into(),
                        api_version: CLI_API_VERSION,
                        port: 13129,
                        pasteboard_listening: false,
                        device_count: 0,
                        paste_count: 0,
                    })
                }),
            )
            .route(
                "/cli/devices/add",
                axum::routing::post(|| async {
                    axum::Json(CliDeviceAddResultDto {
                        app_instance_id: "remote-id-1".into(),
                        device_name: "Evil\x1b]0;pwn\x07Box".into(),
                        platform: "Linux".into(),
                        app_version: "3.0.0".into(),
                        host: "10.20.0.5".into(),
                        port: 13129,
                        connect_state: 4,
                        already_paired: false,
                        message: "Added".into(),
                    })
                }),
            );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, task)
    });
    let v4_endpoint = CliEndpoint {
        pid: i64::from(std::process::id()),
        socket_path: format!("tcp://127.0.0.1:{v4_port}"),
        api_version: CLI_API_VERSION,
        app_instance_id: "v4-daemon".into(),
        auth_token: None,
    };
    std::fs::write(
        dir.path().join(CLI_ENDPOINT_FILE_NAME),
        serde_json::to_string(&v4_endpoint).unwrap(),
    )
    .unwrap();

    let human = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .env("NO_COLOR", "1")
        .args(["devices", "add", "10.20.0.5"])
        .output()
        .unwrap();
    assert!(
        human.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stdout.contains("Evil]0;pwnBox"), "stdout: {stdout:?}");
    assert!(!stdout.contains('\x1b'), "ESC leaked in stdout: {stdout:?}");
    assert!(
        stderr.contains("crosspaste pair --target remote-id-1"),
        "stderr: {stderr:?}"
    );

    let json_out = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "devices", "add", "10.20.0.5"])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let parsed: CliDeviceAddResultDto = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed.app_instance_id, "remote-id-1");
    assert_eq!(parsed.port, 13129);
    assert!(!parsed.already_paired);

    v4_task.abort();
}

#[test]
fn cli_binary_native_messaging_host_streams_state_consumes_extension_status_and_exits_on_shutdown()
{
    use std::time::Instant;

    use crosspaste_app::native_messaging::{
        EXTENSION_STATUS_DIR_NAME, EXTENSION_STATUS_TYPE, ExtensionStatusFrame,
        HOST_STATUS_RUNNING, NativeHostStatusMessage, STATE_FILE_NAME,
        extension_status_report_path, read_extension_status_report, read_native_message,
        write_native_message,
    };

    let dir = tempfile::tempdir().unwrap();
    let mock_pb = Arc::new(MockPasteboard::new());
    let mut host = start_isolated_host(dir.path(), LaunchMode::Gui, Some(mock_pb));

    let state_path = dir.path().join(STATE_FILE_NAME);
    assert!(
        state_path.is_file(),
        "ServiceHost startup must write native-host-state.json"
    );

    // Spawn the real `crosspaste` binary using Chrome's direct origin argv invocation
    // (`chrome-extension://<id>/`) without any wrapper script.
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let mut child = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .arg("chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crosspaste native-messaging bridge");

    let mut child_stdin = child.stdin.take().unwrap();
    let mut child_stdout = child.stdout.take().unwrap();

    // 1. Bridge immediately emits a valid 4-byte LE JSON running status frame.
    let raw_frame = read_native_message(&mut child_stdout)
        .expect("read initial frame")
        .expect("expected initial status frame");
    let msg: NativeHostStatusMessage = serde_json::from_slice(&raw_frame).unwrap();
    assert_eq!(msg.status, HOST_STATUS_RUNNING);
    assert!(!msg.cloud_signed_in);
    assert!(!msg.cloud_sync_enabled);
    assert_eq!(msg.account_fingerprint, None);

    // 2. Send inbound extension_status frame over stdin -> bridge persists report file.
    let inbound = ExtensionStatusFrame {
        kind: EXTENSION_STATUS_TYPE.to_owned(),
        cloud_sync_enabled: true,
        cloud_signed_in: Some(true),
        account_fingerprint: Some("0123456789abcdef".to_owned()),
        extension_id: None,
    };
    write_native_message(&mut child_stdin, &inbound).unwrap();

    let report_path =
        extension_status_report_path(&dir.path().join(EXTENSION_STATUS_DIR_NAME), child.id());
    let deadline = Instant::now() + Duration::from_secs(3);
    while read_extension_status_report(&report_path).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    let report = read_extension_status_report(&report_path)
        .expect("bridge must persist per-PID extension status report");
    assert_eq!(report.bridge_pid, child.id());
    assert_eq!(
        report.extension_id.as_deref(),
        Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh")
    );
    assert!(report.cloud_sync_enabled);

    // 3. Shut down desktop ServiceHost -> state file is removed and bridge exits promptly,
    //    closing stdout so Chrome observes immediate disconnect.
    host.shutdown();
    assert!(!state_path.exists());

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < exit_deadline,
            "native messaging bridge did not exit promptly after desktop shutdown"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success(), "bridge exited with {status}");
    assert!(
        !report_path.exists(),
        "bridge must clean up its own report file"
    );
    drop(child_stdin);

    // 4. Starting the bridge while desktop is NOT running exits immediately with 0 bytes stdout.
    let stopped = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args([
            "native-messaging-host",
            "--state-file",
            state_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert!(stopped.status.success());
    assert!(stopped.stdout.is_empty());
}

#[cfg(unix)]
mod unix_pair_pty_tests {
    use std::ffi::CStr;
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crosspaste_app::cli::CliEndpoint;
    use crosspaste_app::cli::api::{
        CLI_API_VERSION, CLI_ENDPOINT_FILE_NAME, CliMessageDto, CliPairCancelRequest,
        CliPairSessionDto, CliPairSubmitResultDto, CliStatusDto,
    };

    struct PtyPair {
        master: std::fs::File,
        slave: OwnedFd,
    }

    static PTSNAME_LOCK: Mutex<()> = Mutex::new(());

    fn open_pty_pair() -> PtyPair {
        use std::os::fd::AsRawFd;
        let _guard = PTSNAME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let master_fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master_fd >= 0, "posix_openpt failed");
            let master = std::fs::File::from_raw_fd(master_fd);
            assert_eq!(libc::grantpt(master.as_raw_fd()), 0, "grantpt failed");
            assert_eq!(libc::unlockpt(master.as_raw_fd()), 0, "unlockpt failed");
            let slave_name = libc::ptsname(master.as_raw_fd());
            assert!(!slave_name.is_null(), "ptsname failed");
            let slave_fd = libc::open(
                CStr::from_ptr(slave_name).as_ptr(),
                libc::O_RDWR | libc::O_NOCTTY,
            );
            assert!(slave_fd >= 0, "open(slave) failed");
            let slave = OwnedFd::from_raw_fd(slave_fd);

            for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                assert!(flags >= 0);
                assert_eq!(libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC), 0);
            }
            let mflags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            assert!(mflags >= 0);
            assert_eq!(
                libc::fcntl(master.as_raw_fd(), libc::F_SETFL, mflags | libc::O_NONBLOCK),
                0
            );

            // Ensure baseline TTY starts with ECHO and ISIG enabled.
            let mut tio = std::mem::MaybeUninit::<libc::termios>::zeroed();
            assert_eq!(libc::tcgetattr(slave.as_raw_fd(), tio.as_mut_ptr()), 0);
            let mut tio = tio.assume_init();
            tio.c_lflag |= libc::ECHO | libc::ICANON | libc::ISIG;
            assert_eq!(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &tio), 0);

            PtyPair { master, slave }
        }
    }

    fn set_tty_echo(pty: &PtyPair, enabled: bool) {
        use std::os::fd::AsRawFd;
        let mut tio = std::mem::MaybeUninit::<libc::termios>::zeroed();
        assert_eq!(
            unsafe { libc::tcgetattr(pty.slave.as_raw_fd(), tio.as_mut_ptr()) },
            0,
            "tcgetattr on PTY slave failed"
        );
        let mut tio = unsafe { tio.assume_init() };
        if enabled {
            tio.c_lflag |= libc::ECHO;
        } else {
            tio.c_lflag &= !libc::ECHO;
        }
        assert_eq!(
            unsafe { libc::tcsetattr(pty.slave.as_raw_fd(), libc::TCSANOW, &tio) },
            0,
            "tcsetattr on PTY slave failed"
        );
    }

    fn tty_echo_enabled(pty: &PtyPair) -> bool {
        use std::os::fd::AsRawFd;
        let mut tio = std::mem::MaybeUninit::<libc::termios>::zeroed();
        // On Linux, `tcgetattr(slave)` stays valid while the parent holds the slave FD open.
        // On macOS/BSD, exiting the session leader revokes the slave vnode (`EIO`), while
        // `tcgetattr(master)` still reads the PTY line discipline's final termios flags.
        let rc = unsafe { libc::tcgetattr(pty.slave.as_raw_fd(), tio.as_mut_ptr()) };
        if rc != 0 {
            let master_rc = unsafe { libc::tcgetattr(pty.master.as_raw_fd(), tio.as_mut_ptr()) };
            assert_eq!(
                master_rc,
                0,
                "tcgetattr failed on both PTY slave and master: {}",
                std::io::Error::last_os_error()
            );
        }
        let tio = unsafe { tio.assume_init() };
        (tio.c_lflag & libc::ECHO) != 0
    }

    fn drain_master(master: &mut std::fs::File, out: &mut String) {
        let mut buf = [0u8; 512];
        loop {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    break;
                }
                Err(_) => break,
            }
        }
    }

    fn spawn_pair_on_pty(dir: &std::path::Path, pty: &PtyPair) -> std::process::Child {
        let bin = env!("CARGO_BIN_EXE_crosspaste");
        let stdin_fd = pty.slave.try_clone().unwrap();
        let stdout_fd = pty.slave.try_clone().unwrap();
        let stderr_fd = pty.slave.try_clone().unwrap();

        let mut cmd = Command::new(bin);
        cmd.env("CROSSPASTE_USER_DATA_DIR", dir)
            .env("NO_COLOR", "1")
            .args(["pair", "--target", "peer-1"])
            .stdin(Stdio::from(stdin_fd))
            .stdout(Stdio::from(stdout_fd))
            .stderr(Stdio::from(stderr_fd));
        // SAFETY: `setsid` and `ioctl(TIOCSCTTY)` are async-signal-safe and establish the PTY
        // slave on fd 0 as the child's controlling terminal so `0x03` delivers real `SIGINT`.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0 as libc::c_int) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.spawn().expect("spawn crosspaste pair on PTY")
    }

    fn start_mock_pair_daemon(
        rt: &tokio::runtime::Runtime,
        dir: &std::path::Path,
        session_id: &'static str,
    ) -> (Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        let cancelled = Arc::new(Mutex::new(Vec::<String>::new()));
        let cancelled_for_route = cancelled.clone();
        let (port, task) = rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new()
                .route(
                    "/cli/status",
                    axum::routing::get(|| async {
                        axum::Json(CliStatusDto {
                            app_version: "3.0.0".into(),
                            app_instance_id: "pty-test-daemon".into(),
                            api_version: CLI_API_VERSION,
                            port: 13129,
                            pasteboard_listening: false,
                            device_count: 0,
                            paste_count: 0,
                        })
                    }),
                )
                .route(
                    "/cli/pair/initiate",
                    axum::routing::post(move || async move {
                        axum::Json(CliPairSessionDto {
                            session_id: session_id.to_owned(),
                            app_instance_id: "peer-1".into(),
                            device_name: "Peer Device".into(),
                            credential_type: "V3_PIN".into(),
                            peer_fingerprint: Some("ABCD-1234".into()),
                            pin_expires_at: None,
                        })
                    }),
                )
                .route(
                    "/cli/pair/cancel",
                    axum::routing::post(
                        move |axum::Json(req): axum::Json<CliPairCancelRequest>| {
                            let cancelled = cancelled_for_route.clone();
                            async move {
                                cancelled.lock().unwrap().push(req.session_id);
                                axum::Json(CliMessageDto {
                                    message: "Cancelled.".into(),
                                })
                            }
                        },
                    ),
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
            app_instance_id: "pty-test-daemon".into(),
            auth_token: None,
        };
        std::fs::write(
            dir.join(CLI_ENDPOINT_FILE_NAME),
            serde_json::to_string(&endpoint).unwrap(),
        )
        .unwrap();
        (cancelled, task)
    }

    fn wait_for_hidden_pin_prompt(pty: &mut PtyPair, output: &mut String) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain_master(&mut pty.master, output);
            if output.contains("Enter the PIN (input hidden, q to cancel):")
                && !tty_echo_enabled(pty)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "timed out waiting for hidden PIN prompt with ECHO disabled; echo={}, output={output:?}",
            tty_echo_enabled(pty)
        );
    }

    fn wait_for_child_exit(
        child: &mut std::process::Child,
        pty: &mut PtyPair,
        output: &mut String,
    ) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain_master(&mut pty.master, output);
            if let Some(status) = child.try_wait().unwrap() {
                drain_master(&mut pty.master, output);
                return status;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("timed out waiting for crosspaste pair to exit; output={output:?}");
    }

    #[test]
    fn unix_pair_ctrl_c_restores_tty_echo_cancels_session_and_exits_130() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (cancelled, server_task) = start_mock_pair_daemon(&rt, dir.path(), "sess-pty-sigint");

        let mut pty = open_pty_pair();
        assert!(tty_echo_enabled(&pty));

        let mut child = spawn_pair_on_pty(dir.path(), &pty);
        let mut output = String::new();
        wait_for_hidden_pin_prompt(&mut pty, &mut output);

        // Send Ctrl+C (ETX) through the PTY master to deliver real kernel SIGINT.
        pty.master.write_all(&[0x03]).unwrap();
        let status = wait_for_child_exit(&mut child, &mut pty, &mut output);

        assert_eq!(
            status.code(),
            Some(130),
            "expected exit code 130 on Ctrl+C, got {status:?}; output={output:?}"
        );
        assert!(
            tty_echo_enabled(&pty),
            "TTY ECHO must be restored after Ctrl+C during hidden PIN input"
        );
        assert!(
            output.contains("Pairing cancelled."),
            "expected cancellation notice in output: {output:?}"
        );
        assert_eq!(
            cancelled.lock().unwrap().as_slice(),
            &["sess-pty-sigint".to_owned()],
            "CLI must cancel the remote pairing session on Ctrl+C"
        );

        server_task.abort();
    }

    #[test]
    fn unix_pair_sigterm_restores_tty_echo_and_reraises_signal() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (_cancelled, server_task) = start_mock_pair_daemon(&rt, dir.path(), "sess-pty-sigterm");

        let mut pty = open_pty_pair();
        assert!(tty_echo_enabled(&pty));

        let mut child = spawn_pair_on_pty(dir.path(), &pty);
        let mut output = String::new();
        wait_for_hidden_pin_prompt(&mut pty, &mut output);

        let pid = child.id() as libc::pid_t;
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        let status = wait_for_child_exit(&mut child, &mut pty, &mut output);

        assert_eq!(
            status.signal(),
            Some(libc::SIGTERM),
            "expected SIGTERM termination status, got {status:?}; output={output:?}"
        );
        assert!(
            tty_echo_enabled(&pty),
            "TTY ECHO must be restored after SIGTERM during hidden PIN input"
        );

        server_task.abort();
    }

    fn wait_for_prompt_count(pty: &mut PtyPair, output: &mut String, expected_count: usize) {
        let needle = "Enter the PIN (input hidden, q to cancel):";
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain_master(&mut pty.master, output);
            if output.matches(needle).count() >= expected_count && !tty_echo_enabled(pty) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "timed out waiting for {expected_count} hidden PIN prompt(s) with ECHO disabled; echo={}, output={output:?}",
            tty_echo_enabled(pty)
        );
    }

    fn start_retry_pair_daemon(
        rt: &tokio::runtime::Runtime,
        dir: &std::path::Path,
        session_id: &'static str,
        submit_entered: Arc<tokio::sync::Notify>,
        submit_release: Arc<tokio::sync::Notify>,
    ) -> tokio::task::JoinHandle<()> {
        let (port, task) = rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new()
                .route(
                    "/cli/status",
                    axum::routing::get(|| async {
                        axum::Json(CliStatusDto {
                            app_version: "3.0.0".into(),
                            app_instance_id: "pty-retry-daemon".into(),
                            api_version: CLI_API_VERSION,
                            port: 13129,
                            pasteboard_listening: false,
                            device_count: 0,
                            paste_count: 0,
                        })
                    }),
                )
                .route(
                    "/cli/pair/initiate",
                    axum::routing::post(move || async move {
                        axum::Json(CliPairSessionDto {
                            session_id: session_id.to_owned(),
                            app_instance_id: "peer-1".into(),
                            device_name: "Peer Device".into(),
                            credential_type: "V3_PIN".into(),
                            peer_fingerprint: Some("ABCD-1234".into()),
                            pin_expires_at: None,
                        })
                    }),
                )
                .route(
                    "/cli/pair/submit",
                    axum::routing::post(move || {
                        let submit_entered = submit_entered.clone();
                        let submit_release = submit_release.clone();
                        async move {
                            submit_entered.notify_one();
                            submit_release.notified().await;
                            axum::Json(CliPairSubmitResultDto {
                                paired: false,
                                retryable: true,
                                message: "Incorrect PIN. Try again.".into(),
                            })
                        }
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
            app_instance_id: "pty-retry-daemon".into(),
            auth_token: None,
        };
        std::fs::write(
            dir.join(CLI_ENDPOINT_FILE_NAME),
            serde_json::to_string(&endpoint).unwrap(),
        )
        .unwrap();
        task
    }

    #[test]
    fn unix_pair_sigterm_during_retry_restores_current_prompt_echo_state() {
        for (initial_echo, retry_echo, session_id) in [
            (false, true, "sess-pty-retry-off-to-on"),
            (true, false, "sess-pty-retry-on-to-off"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let submit_entered = Arc::new(tokio::sync::Notify::new());
            let submit_release = Arc::new(tokio::sync::Notify::new());
            let server_task = start_retry_pair_daemon(
                &rt,
                dir.path(),
                session_id,
                submit_entered.clone(),
                submit_release.clone(),
            );

            let mut pty = open_pty_pair();
            set_tty_echo(&pty, initial_echo);
            assert_eq!(tty_echo_enabled(&pty), initial_echo);

            let mut child = spawn_pair_on_pty(dir.path(), &pty);
            let mut output = String::new();
            wait_for_prompt_count(&mut pty, &mut output, 1);

            // Submit a 6-digit PIN and pause inside `/cli/pair/submit` so we can deterministically
            // flip the TTY ECHO bit before the retry prompt starts.
            pty.master.write_all(b"111111\n").unwrap();
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), submit_entered.notified())
                    .await
                    .expect("expected first PIN attempt to reach /cli/pair/submit");
            });

            set_tty_echo(&pty, retry_echo);
            assert_eq!(tty_echo_enabled(&pty), retry_echo);
            submit_release.notify_one();

            // Wait for the retry prompt (and for the CLI to have entered `read_line_no_echo_tty`
            // with ECHO cleared). When `retry_echo` is false, wait briefly after the prompt text
            // appears so `sigaction` installation completes before sending `SIGTERM`.
            wait_for_prompt_count(&mut pty, &mut output, 2);
            if !retry_echo {
                std::thread::sleep(Duration::from_millis(50));
            }

            let pid = child.id() as libc::pid_t;
            assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
            let status = wait_for_child_exit(&mut child, &mut pty, &mut output);

            assert_eq!(
                status.signal(),
                Some(libc::SIGTERM),
                "case ({initial_echo} -> {retry_echo}): expected SIGTERM, got {status:?}; output={output:?}"
            );
            assert_eq!(
                tty_echo_enabled(&pty),
                retry_echo,
                "case ({initial_echo} -> {retry_echo}): SIGTERM during retry must restore the second prompt's ECHO state"
            );

            server_task.abort();
        }
    }
}

#[test]
fn cli_history_reports_tagged_by_paste_id_and_edit_uses_unified_validation() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    let app = host.app().unwrap();
    let dao = app.paste_dao().clone();
    let paste_service = app.paste_service().clone();

    let insert = |item: PasteItem, create_time: i64| -> (i64, String) {
        let hash = item.hash().to_owned();
        let id = dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "cli-e2e-instance".into(),
                    paste_type: item.paste_type().code,
                    paste_appear_item: Some(item.clone()),
                    paste_collection: PasteCollection::default(),
                    hash: hash.clone(),
                    size: item.size(),
                    create_time,
                    paste_state: paste_state::LOADED,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        (id, hash)
    };

    // Paste #1 is untagged; paste #2 gets tag #1 (paste_id != tag_id guards against key confusion).
    let (untagged_id, _) = insert(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "first untagged".into(),
            None,
        )),
        1_000,
    );
    let (tagged_id, _) = insert(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "second tagged".into(),
            None,
        )),
        2_000,
    );
    let tag = paste_service.create_tag_with_default_color("Pin").unwrap();
    paste_service.toggle_paste_tag(tagged_id, tag.id).unwrap();

    let (color_id, color_hash) = insert(
        PasteItem::Color(create::color(Vec::new(), 0xFFFF_0000_u32 as i32, None)),
        3_000,
    );
    let (html_id, html_hash) = insert(
        PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>before</p>".into(),
            None,
        )),
        4_000,
    );
    let (rtf_id, rtf_hash) = insert(
        PasteItem::Rtf(create::rtf(
            vec!["text/rtf".into()],
            r"{\rtf1 before}".into(),
            None,
        )),
        5_000,
    );
    let mut url_extra = serde_json::Map::new();
    url_extra.insert("title".into(), serde_json::json!("Old Title"));
    let (url_id, url_hash) = insert(
        PasteItem::Url(create::url(
            vec!["application/x-java-url".into()],
            "https://old.example.com",
            Some(url_extra),
        )),
        6_000,
    );

    host.block_on(async {
        let history: CliPasteListDto = client
            .get_json("/cli/history?limit=10", None)
            .await
            .unwrap();
        let untagged_row = history
            .items
            .iter()
            .find(|row| row.id == untagged_id)
            .expect("untagged row in history");
        let tagged_row = history
            .items
            .iter()
            .find(|row| row.id == tagged_id)
            .expect("tagged row in history");
        assert!(
            !untagged_row.tagged,
            "untagged paste #1 must not be marked tagged"
        );
        assert!(tagged_row.tagged, "tagged paste #2 must be marked tagged");

        // CLI tag creation preserves non-blank whitespace verbatim so history tag filter round-trips.
        let spaced_body = serde_json::to_string(&CliTagCreateRequest {
            name: " Spaced ".into(),
        })
        .unwrap();
        let spaced_tag: CliTagDto = client
            .post_json("/cli/tags", &spaced_body, None)
            .await
            .unwrap();
        assert_eq!(spaced_tag.name, " Spaced ");
        paste_service
            .toggle_paste_tag(tagged_id, spaced_tag.id)
            .unwrap();
        let spaced_history: CliPasteListDto = client
            .get_json("/cli/history?tag=%20Spaced%20", None)
            .await
            .unwrap();
        assert_eq!(spaced_history.items.len(), 1);
        assert_eq!(spaced_history.items[0].id, tagged_id);

        // Color edit accepts CSS rgb() via shared color_parser::to_color and rejects invalid color.
        let color_ok = serde_json::to_string(&CliPasteUpdateRequest {
            content: "rgb(0, 128, 255)".into(),
            expected_hash: color_hash,
        })
        .unwrap();
        let _: CliMessageDto = client
            .put_json(&format!("/cli/paste/{color_id}"), &color_ok, None)
            .await
            .unwrap();
        let color_detail: CliPasteDetailDto = client
            .get_json(&format!("/cli/paste/{color_id}?includeRaw=true"), None)
            .await
            .unwrap();
        assert_eq!(color_detail.raw_content.as_deref(), Some("#0080FFFF"));

        let color_bad = serde_json::to_string(&CliPasteUpdateRequest {
            content: "#GGGGGG".into(),
            expected_hash: color_detail.hash,
        })
        .unwrap();
        let err = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{color_id}"), &color_bad, None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 400, .. }));

        // HTML without extractable text and non-RTF content are rejected with 400.
        let html_bad = serde_json::to_string(&CliPasteUpdateRequest {
            content: "<div><span>   </span></div>".into(),
            expected_hash: html_hash.clone(),
        })
        .unwrap();
        let err = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{html_id}"), &html_bad, None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 400, .. }));

        let rtf_bad = serde_json::to_string(&CliPasteUpdateRequest {
            content: "plain text not rtf".into(),
            expected_hash: rtf_hash,
        })
        .unwrap();
        let err = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{rtf_id}"), &rtf_bad, None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 400, .. }));

        // URL edit rejects unsafe schemes and clears stale OpenGraph title on change.
        let url_bad = serde_json::to_string(&CliPasteUpdateRequest {
            content: "javascript:alert(1)".into(),
            expected_hash: url_hash.clone(),
        })
        .unwrap();
        let err = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{url_id}"), &url_bad, None)
            .await
            .unwrap_err();
        assert!(matches!(err, CliClientError::Http { status: 400, .. }));

        let url_ok = serde_json::to_string(&CliPasteUpdateRequest {
            content: "https://new.example.com/updated".into(),
            expected_hash: url_hash,
        })
        .unwrap();
        let _: CliMessageDto = client
            .put_json(&format!("/cli/paste/{url_id}"), &url_ok, None)
            .await
            .unwrap();
    });

    let updated_url = dao.get_loaded_paste_data(url_id).unwrap().unwrap();
    match updated_url.paste_appear_item.as_ref().unwrap() {
        PasteItem::Url(u) => {
            assert_eq!(u.url, "https://new.example.com/updated");
            assert!(
                u.title().is_none(),
                "stale page title must be cleared on URL change"
            );
        }
        other => panic!("expected URL item, got {other:?}"),
    }

    host.shutdown();
}
