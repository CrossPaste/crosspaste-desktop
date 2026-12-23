#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use crosspaste_app::cli::plugin_api::{PLUGIN_AUTH_TOKEN_HEADER, PluginSelfDto};
use crosspaste_app::plugin::{MANIFEST_FILE_NAME, PluginEnableApproval, ServiceLifecycleState};
use crosspaste_app::{AppModule, Bootstrap, LaunchMode};
use http_body_util::{BodyExt, Empty};
use hyper::Request;
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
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
