#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use crosspaste_app::account::{CloudResult, HttpCloudAccountClient};
use crosspaste_app::cli::plugin_api::{PLUGIN_AUTH_TOKEN_HEADER, PluginAccountDto, PluginSelfDto};
use crosspaste_app::config::{AppConfig, ConfigManager};
use crosspaste_app::plugin::{MANIFEST_FILE_NAME, PluginEnableApproval, ServiceLifecycleState};
use crosspaste_app::{AppModule, Bootstrap, LaunchMode};
use http_body_util::{BodyExt, Empty};
use hyper::Request;
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::UnixStream;

async fn get_over_uds(socket_path: &str, uri: &str, plugin_token: &str) -> (u16, Vec<u8>) {
    let stream = UnixStream::connect(socket_path).await.unwrap();
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .header("Host", "localhost")
        .header(PLUGIN_AUTH_TOKEN_HEADER, plugin_token)
        .body(Empty::<Bytes>::new())
        .unwrap();
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status().as_u16();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_module_spawns_service_plugin_and_serves_plugin_v1_over_uds() {
    let tmp = tempfile::tempdir().unwrap();
    let user_dir = tmp.path().join("user-data");
    std::fs::create_dir_all(&user_dir).unwrap();

    let bootstrap_file = tmp.path().join("bootstrap.json");
    let shutdown_file = tmp.path().join("shutdown.json");
    let plugin_dir = user_dir.join("plugins").join("mouse-smoke");
    std::fs::create_dir_all(&plugin_dir).unwrap();

    let script = format!(
        r#"#!/bin/sh
IFS= read -r boot
printf '%s\n' "$boot" > "{boot_out}"
printf '{{"type":"ready","hasSettingsUi":true,"summary":"ok"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      printf '%s\n' "$line" > "{shut_out}"
      exit 0
      ;;
  esac
done
"#,
        boot_out = bootstrap_file.display(),
        shut_out = shutdown_file.display(),
    );
    let script_path = plugin_dir.join("run.sh");
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let manifest = r#"{
      "id": "com.crosspaste.mouse.smoke",
      "version": "1.0.0",
      "name": { "en": "Mouse Smoke" },
      "runtime": "service",
      "capabilities": ["devices.read", "peer.psk"],
      "service": {
        "startupTimeoutMs": 5000,
        "shutdownTimeoutMs": 3000,
        "restartPolicy": "onFailure"
      },
      "platforms": {
        "macos": { "command": ["/bin/sh", "run.sh"] },
        "linux": { "command": ["/bin/sh", "run.sh"] }
      }
    }"#;
    std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest).unwrap();

    let mut config = crosspaste_app::config::AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.mcp.enabled = false;
    let bootstrap = Bootstrap {
        user_dir: user_dir.clone(),
        data_dir: user_dir.clone(),
        app_instance_id: "e2e-service-plugin-host".to_owned(),
        secure_key_pair: crosspaste_crypto::SecureKeyPair::generate(),
        tls_identity: crosspaste_crypto::TlsIdentity::generate(),
        config,
        state: crosspaste_app::state::AppState::default(),
    };
    let mut app = AppModule::new_with_pasteboard(bootstrap, None).unwrap();
    app.start_with_mode(LaunchMode::Headless).await.unwrap();

    // Reload and explicitly enable the service plugin with matching approval.
    let plugins = app.plugin_repository().reload().await;
    let found = plugins
        .iter()
        .find(|p| p.directory == plugin_dir)
        .expect("service plugin must be discovered");
    let approval = PluginEnableApproval::from_manifest(found.manifest.as_ref().unwrap());
    app.plugin_repository()
        .set_enabled(&plugin_dir, true, Some(&approval))
        .await;

    let mut state_rx = app.plugin_supervisor().subscribe_states();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(state) = state_rx.borrow().get(&plugin_dir)
                && state.state == ServiceLifecycleState::Running
            {
                assert!(state.has_settings_ui);
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("service plugin did not reach Running state");

    let boot_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&bootstrap_file).unwrap()).unwrap();
    let endpoint = boot_json["api"]["endpoint"].as_str().unwrap();
    let token = boot_json["api"]["token"].as_str().unwrap();
    assert_eq!(
        boot_json["pluginId"].as_str(),
        Some("com.crosspaste.mouse.smoke")
    );

    let (status, body) = get_over_uds(endpoint, "/plugin/v1/self", token).await;
    assert_eq!(status, 200);
    let self_dto: PluginSelfDto = serde_json::from_slice(&body).unwrap();
    assert_eq!(self_dto.plugin_id, "com.crosspaste.mouse.smoke");
    assert_eq!(self_dto.app_instance_id, app.app_info().app_instance_id);
    assert_eq!(self_dto.capabilities, vec!["devices.read", "peer.psk"]);

    app.shutdown().await;
    assert_eq!(app.plugin_session_registry().active_count(), 0);
    let shut_text = std::fs::read_to_string(&shutdown_file).unwrap();
    assert!(shut_text.contains("\"reason\":\"appExit\""), "{shut_text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_plugin_account_bridge_pushes_account_changed_and_serves_scoped_assertion() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let assertion_hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = assertion_hits.clone();
    let mock_cloud = Router::new()
        .route(
            "/v1/auth/code/verify",
            post(|| async {
                Json(json!({
                    "accountId": "acc-e2e",
                    "deviceId": "dev-e2e",
                    "isNewAccount": false,
                    "token": {
                        "accessToken": "primary-access-token-secret",
                        "expiresIn": 3600,
                        "plan": "none",
                        "quota": { "storageBytes": 0, "maxItemBytes": 0, "retentionDays": 0 }
                    }
                }))
            }),
        )
        .route(
            "/v1/account",
            get(|| async {
                Json(json!({
                    "accountId": "acc-e2e",
                    "identities": [{ "provider": "email", "subject": "e2e@example.com" }],
                    "plan": "none",
                    "entitlementEndsAt": null,
                    "entitlements": ["com.crosspaste.mouse.v1"],
                    "quota": { "storageBytes": 0, "maxItemBytes": 0, "retentionDays": 0 },
                    "usedBytes": 0,
                    "createdAt": 1750000000,
                    "canDeleteAccount": true
                }))
            }),
        )
        .route(
            "/v1/account/plugin-assertion",
            post(move |Json(body): Json<serde_json::Value>| {
                let hits = hits_for_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["pluginId"].as_str(), Some("com.crosspaste.mouse"));
                    Json(json!({
                        "pluginId": "com.crosspaste.mouse",
                        "email": "e2e@example.com",
                        "accountAssertion": "eyJhbGciOiJFUzI1NiJ9.e2e-scoped-assertion",
                        "expiresIn": 300,
                        "expiresAt": 1900000300,
                        "scope": "license:read license:activate"
                    }))
                }
            }),
        )
        .route(
            "/v1/devices/{id}",
            delete(|| async { StatusCode::NO_CONTENT }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cloud_addr = listener.local_addr().unwrap();
    let cloud_server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_cloud).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let user_dir = tmp.path().join("user-data");
    std::fs::create_dir_all(&user_dir).unwrap();

    let bootstrap_file = tmp.path().join("bootstrap.json");
    let stdin_log = tmp.path().join("stdin.log");
    let plugin_dir = user_dir.join("plugins").join("crossmouse-e2e");
    std::fs::create_dir_all(&plugin_dir).unwrap();

    let script = format!(
        r#"#!/bin/sh
IFS= read -r boot
printf '%s\n' "$boot" > "{boot_out}"
printf '{{"type":"ready","hasSettingsUi":false,"summary":"ok"}}\n'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{stdin_out}"
  case "$line" in
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
"#,
        boot_out = bootstrap_file.display(),
        stdin_out = stdin_log.display(),
    );
    let script_path = plugin_dir.join("run.sh");
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let manifest = r#"{
      "id": "com.crosspaste.mouse",
      "version": "1.0.0",
      "name": { "en": "CrossMouse" },
      "runtime": "service",
      "capabilities": ["devices.read", "account.read"],
      "service": {
        "startupTimeoutMs": 5000,
        "shutdownTimeoutMs": 3000,
        "restartPolicy": "onFailure"
      },
      "platforms": {
        "macos": { "command": ["/bin/sh", "run.sh"] },
        "linux": { "command": ["/bin/sh", "run.sh"] }
      }
    }"#;
    std::fs::write(plugin_dir.join(MANIFEST_FILE_NAME), manifest).unwrap();

    let mut config = AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.mcp.enabled = false;
    let bootstrap = Bootstrap {
        user_dir: user_dir.clone(),
        data_dir: user_dir.clone(),
        app_instance_id: "e2e-account-bridge-host".to_owned(),
        secure_key_pair: crosspaste_crypto::SecureKeyPair::generate(),
        tls_identity: crosspaste_crypto::TlsIdentity::generate(),
        config: config.clone(),
        state: crosspaste_app::state::AppState::default(),
    };
    let cloud_client = Arc::new(HttpCloudAccountClient::with_base_url(
        Arc::new(ConfigManager::for_user_dir(&user_dir, config)),
        format!("http://{cloud_addr}"),
    ));
    let mut app = AppModule::new_with_cloud_client(bootstrap, None, cloud_client).unwrap();
    app.start_with_mode(LaunchMode::Headless).await.unwrap();

    let plugins = app.plugin_repository().reload().await;
    let found = plugins
        .iter()
        .find(|p| p.directory == plugin_dir)
        .expect("service plugin must be discovered");
    let approval = PluginEnableApproval::from_manifest(found.manifest.as_ref().unwrap());
    app.plugin_repository()
        .set_enabled(&plugin_dir, true, Some(&approval))
        .await;

    let mut state_rx = app.plugin_supervisor().subscribe_states();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(state) = state_rx.borrow().get(&plugin_dir)
                && state.state == ServiceLifecycleState::Running
            {
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("service plugin did not reach Running state");

    let boot_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&bootstrap_file).unwrap()).unwrap();
    let endpoint = boot_json["api"]["endpoint"].as_str().unwrap();
    let token = boot_json["api"]["token"].as_str().unwrap();

    // 1. Signed out -> GET /plugin/v1/account returns {"signedIn":false}.
    let (status, body) = get_over_uds(endpoint, "/plugin/v1/account", token).await;
    assert_eq!(status, 200);
    assert_eq!(std::str::from_utf8(&body).unwrap(), r#"{"signedIn":false}"#);

    // 2. Sign in -> pushes accountChanged(true) on stdin and serves cached scoped assertion.
    assert_eq!(
        app.cloud_session()
            .verify_email_code("e2e@example.com", "chg-e2e", "123456")
            .await,
        CloudResult::Ok(())
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&stdin_log)
                && text.contains(r#"{"type":"accountChanged","signedIn":true}"#)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("plugin did not receive accountChanged(true)");

    let (status, body) = get_over_uds(endpoint, "/plugin/v1/account", token).await;
    assert_eq!(status, 200);
    let raw = std::str::from_utf8(&body).unwrap();
    assert!(
        !raw.contains("primary-access-token-secret"),
        "primary accessToken must never leak over /plugin/v1/account: {raw}"
    );
    let account_dto: PluginAccountDto = serde_json::from_slice(&body).unwrap();
    assert!(account_dto.signed_in);
    assert_eq!(account_dto.email.as_deref(), Some("e2e@example.com"));
    assert_eq!(
        account_dto.account_assertion.as_deref(),
        Some("eyJhbGciOiJFUzI1NiJ9.e2e-scoped-assertion")
    );
    assert_eq!(account_dto.expires_at, Some(1_900_000_300));

    // Repeat call hits in-memory cache.
    let (status, _) = get_over_uds(endpoint, "/plugin/v1/account", token).await;
    assert_eq!(status, 200);
    assert_eq!(assertion_hits.load(Ordering::SeqCst), 1);

    // 3. Sign out -> pushes accountChanged(false) on stdin and returns {"signedIn":false}.
    app.cloud_session().sign_out().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&stdin_log)
                && text.contains(r#"{"type":"accountChanged","signedIn":false}"#)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("plugin did not receive accountChanged(false)");

    let (status, body) = get_over_uds(endpoint, "/plugin/v1/account", token).await;
    assert_eq!(status, 200);
    assert_eq!(std::str::from_utf8(&body).unwrap(), r#"{"signedIn":false}"#);

    app.shutdown().await;
    cloud_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn official_plugin_installer_e2e_install_start_upgrade_reapprove_and_uninstall() {
    use crosspaste_app::plugin::catalog::OFFICIAL_CROSSMOUSE_PLUGIN_ID;
    use crosspaste_app::plugin::compatibility::normalize_plugin_arch;
    use crosspaste_app::plugin::installer::PluginArchiveLimits;
    use crosspaste_app::plugin_installer::{HttpOfficialPluginTransport, OfficialPluginManager};
    use sha2::{Digest, Sha256};
    use std::io::Write as _;
    use std::sync::RwLock;

    struct ServedRelease {
        manifest_json: String,
        checksums_txt: String,
        archive_name: String,
        archive_bytes: Vec<u8>,
    }

    fn build_release(
        version: &str,
        capabilities: &[&str],
        archive_name: &str,
        bootstrap_out: &std::path::Path,
        shutdown_out: &std::path::Path,
    ) -> ServedRelease {
        let os = if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        let arch = normalize_plugin_arch(std::env::consts::ARCH);
        let script = format!(
            r#"#!/bin/sh
IFS= read -r boot
printf '%s\n' "$boot" > "{boot_out}"
printf '{{"type":"ready","hasSettingsUi":true,"summary":"{ver}"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      printf '%s\n' "$line" > "{shut_out}"
      exit 0
      ;;
  esac
done
"#,
            boot_out = bootstrap_out.display(),
            shut_out = shutdown_out.display(),
            ver = version,
        );
        let manifest = json!({
            "id": OFFICIAL_CROSSMOUSE_PLUGIN_ID,
            "version": version,
            "minAppVersion": "3.0.1",
            "name": { "en": "CrossMouse" },
            "runtime": "service",
            "capabilities": capabilities,
            "service": {
                "startupTimeoutMs": 5000,
                "shutdownTimeoutMs": 3000,
                "restartPolicy": "onFailure"
            },
            "platforms": {
                "macos": { "command": ["./run.sh"] },
                "linux": { "command": ["./run.sh"] }
            }
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();

        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let manifest_opts = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
            writer
                .start_file(MANIFEST_FILE_NAME, manifest_opts)
                .unwrap();
            writer.write_all(&manifest_bytes).unwrap();

            let script_opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            writer.start_file("run.sh", script_opts).unwrap();
            writer.write_all(script.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        let archive_bytes = cursor.into_inner();
        let mut hasher = Sha256::new();
        hasher.update(&archive_bytes);
        let digest = hasher.finalize();
        let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();

        let release_manifest = json!({
            "schemaVersion": 1,
            "pluginId": OFFICIAL_CROSSMOUSE_PLUGIN_ID,
            "version": version,
            "minAppVersion": "3.0.1",
            "runtime": "service",
            "checksumsFile": "SHA256SUMS.txt",
            "artifacts": [
                {
                    "os": os,
                    "arch": [arch],
                    "archiveFormat": "zip",
                    "filename": archive_name,
                    "sha256": sha256,
                    "sizeBytes": archive_bytes.len(),
                    "entrypoint": "./run.sh",
                    "signed": false,
                    "notarized": false
                }
            ]
        });
        ServedRelease {
            manifest_json: serde_json::to_string_pretty(&release_manifest).unwrap(),
            checksums_txt: format!("{sha256}  {archive_name}\n"),
            archive_name: archive_name.to_owned(),
            archive_bytes,
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let user_dir = tmp.path().join("user-data");
    std::fs::create_dir_all(&user_dir).unwrap();
    let bootstrap_file = tmp.path().join("bootstrap.json");
    let shutdown_file = tmp.path().join("shutdown.json");

    let served = Arc::new(RwLock::new(build_release(
        "0.1.0",
        &["devices.read", "peer.psk"],
        "crossmouse-0.1.0.zip",
        &bootstrap_file,
        &shutdown_file,
    )));

    let served_manifest = served.clone();
    let served_sums = served.clone();
    let served_asset = served.clone();
    let app_router = Router::new()
        .route(
            "/release-manifest.json",
            get(move || {
                let s = served_manifest.clone();
                async move { s.read().unwrap().manifest_json.clone() }
            }),
        )
        .route(
            "/SHA256SUMS.txt",
            get(move || {
                let s = served_sums.clone();
                async move { s.read().unwrap().checksums_txt.clone() }
            }),
        )
        .route(
            "/{file}",
            get(
                move |axum::extract::Path(file): axum::extract::Path<String>| {
                    let s = served_asset.clone();
                    async move {
                        let guard = s.read().unwrap();
                        if file == guard.archive_name {
                            (StatusCode::OK, guard.archive_bytes.clone())
                        } else {
                            (StatusCode::NOT_FOUND, Vec::new())
                        }
                    }
                },
            ),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app_router).await;
    });

    let mut config = AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.mcp.enabled = false;
    let bootstrap = Bootstrap {
        user_dir: user_dir.clone(),
        data_dir: user_dir.clone(),
        app_instance_id: "e2e-official-installer-host".to_owned(),
        secure_key_pair: crosspaste_crypto::SecureKeyPair::generate(),
        tls_identity: crosspaste_crypto::TlsIdentity::generate(),
        config,
        state: crosspaste_app::state::AppState::default(),
    };
    let mut app = AppModule::new_with_pasteboard(bootstrap, None).unwrap();
    app.start_with_mode(LaunchMode::Headless).await.unwrap();

    let manager = OfficialPluginManager::with_transport(
        format!("http://{addr}/release-manifest.json"),
        Arc::new(HttpOfficialPluginTransport::new(
            app.config_manager().clone(),
        )),
        app.plugin_repository().clone(),
        app.plugin_supervisor().clone(),
        PluginArchiveLimits::default(),
    );

    // 1. Refresh catalog and install v0.1.0 (fresh install stays disabled and requires consent).
    let snap = manager
        .refresh_catalog(true)
        .await
        .expect("catalog refresh must succeed");
    let rec = snap
        .catalog
        .get(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .expect("catalog entry must be present");
    assert_eq!(rec.manifest.version, "0.1.0");

    let installed = manager
        .install_or_update(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .await
        .expect("fresh install must succeed");
    assert!(!installed.was_upgrade);
    assert!(!installed.auto_enabled);
    assert!(installed.requires_enable_consent);
    let plugin_dir = installed.directory.clone();
    assert!(plugin_dir.join(MANIFEST_FILE_NAME).is_file());

    // 2. Approve and enable v0.1.0 -> supervisor launches process and /plugin/v1/self works.
    let plugins = app.plugin_repository().reload().await;
    let found = plugins
        .iter()
        .find(|p| p.directory == plugin_dir)
        .expect("installed plugin must be discovered");
    let approval = PluginEnableApproval::from_manifest(found.manifest.as_ref().unwrap());
    app.plugin_repository()
        .set_enabled(&plugin_dir, true, Some(&approval))
        .await;

    let mut state_rx = app.plugin_supervisor().subscribe_states();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(state) = state_rx.borrow().get(&plugin_dir)
                && state.state == ServiceLifecycleState::Running
                && state.plugin_version == "0.1.0"
                && state.status_message.as_deref() == Some("0.1.0")
            {
                assert!(state.has_settings_ui);
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("v0.1.0 service plugin did not reach Running state");

    let boot_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&bootstrap_file).unwrap()).unwrap();
    let endpoint = boot_json["api"]["endpoint"].as_str().unwrap();
    let token = boot_json["api"]["token"].as_str().unwrap();
    let (status, body) = get_over_uds(endpoint, "/plugin/v1/self", token).await;
    assert_eq!(status, 200);
    let self_dto: PluginSelfDto = serde_json::from_slice(&body).unwrap();
    assert_eq!(self_dto.plugin_id, OFFICIAL_CROSSMOUSE_PLUGIN_ID);

    // 3. Upgrade to v0.2.0 with identical capabilities -> auto-enabled & restarted cleanly.
    *served.write().unwrap() = build_release(
        "0.2.0",
        &["devices.read", "peer.psk"],
        "crossmouse-0.2.0.zip",
        &bootstrap_file,
        &shutdown_file,
    );
    let upgraded = manager
        .install_or_update(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .await
        .expect("same-capability upgrade must succeed");
    assert!(upgraded.was_upgrade);
    assert!(upgraded.auto_enabled);
    assert!(!upgraded.requires_enable_consent);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(state) = state_rx.borrow().get(&plugin_dir)
                && state.state == ServiceLifecycleState::Running
                && state.plugin_version == "0.2.0"
                && state.status_message.as_deref() == Some("0.2.0")
            {
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("upgraded v0.2.0 service plugin did not restart into Running state");

    // 4. Upgrade to v0.3.0 with expanded capabilities -> downgraded to disabled + consent required.
    *served.write().unwrap() = build_release(
        "0.3.0",
        &["devices.read", "peer.psk", "account.read"],
        "crossmouse-0.3.0.zip",
        &bootstrap_file,
        &shutdown_file,
    );
    let expanded = manager
        .install_or_update(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .await
        .expect("expanded-capability upgrade must succeed");
    assert!(expanded.was_upgrade);
    assert!(!expanded.auto_enabled);
    assert!(expanded.requires_enable_consent);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = state_rx.borrow().get(&plugin_dir).map(|s| s.state);
            if matches!(state, None | Some(ServiceLifecycleState::Stopped)) {
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("expanded-capability upgrade must stop running service until re-approved");

    // 5. Re-enable v0.3.0, then uninstall cleanly -> stops service, deletes directory & DB row.
    let plugins_v3 = app.plugin_repository().reload().await;
    let found_v3 = plugins_v3
        .iter()
        .find(|p| p.directory == plugin_dir)
        .expect("v0.3.0 plugin must exist");
    let approval_v3 = PluginEnableApproval::from_manifest(found_v3.manifest.as_ref().unwrap());
    app.plugin_repository()
        .set_enabled(&plugin_dir, true, Some(&approval_v3))
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(state) = state_rx.borrow().get(&plugin_dir)
                && state.state == ServiceLifecycleState::Running
                && state.plugin_version == "0.3.0"
                && state.status_message.as_deref() == Some("0.3.0")
            {
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("re-approved v0.3.0 service plugin did not reach Running state");

    manager
        .uninstall(OFFICIAL_CROSSMOUSE_PLUGIN_ID, Some(&plugin_dir))
        .await
        .expect("uninstall must succeed");
    assert!(!plugin_dir.exists(), "plugin directory must be removed");
    assert!(
        app.plugin_repository()
            .reload()
            .await
            .iter()
            .all(|p| p.directory != plugin_dir)
    );

    manager.shutdown();
    app.shutdown().await;
    server.abort();
}
