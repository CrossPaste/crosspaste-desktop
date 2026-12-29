#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use crosspaste_app::config::AppConfig;
use crosspaste_app::plugin::{
    BUNDLED_PLUGINS_DIR_ENV, MANIFEST_FILE_NAME, OFFICIAL_CROSSMOUSE_PLUGIN_ID,
    PluginEnableApproval, PluginSource, ServiceLifecycleState,
};
use crosspaste_app::{AppModule, Bootstrap, LaunchMode};
use crosspaste_storage::plugin::PluginStateDao;

fn make_bootstrap(user_dir: &Path) -> Bootstrap {
    let mut config = AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.mcp.enabled = false;
    Bootstrap {
        user_dir: user_dir.to_path_buf(),
        data_dir: user_dir.to_path_buf(),
        app_instance_id: "e2e-app-bundled-plugin-host".to_owned(),
        secure_key_pair: crosspaste_crypto::SecureKeyPair::generate(),
        tls_identity: crosspaste_crypto::TlsIdentity::generate(),
        config,
        state: crosspaste_app::state::AppState::default(),
    }
}

fn write_bundled_manifest(
    manifest_path: &Path,
    version: &str,
    command: &str,
    capabilities: &[&str],
    hosts: &[&str],
) {
    let manifest = serde_json::json!({
        "id": OFFICIAL_CROSSMOUSE_PLUGIN_ID,
        "version": version,
        "minAppVersion": "3.0.1",
        "name": { "en": "CrossMouse", "zh": "CrossMouse 键鼠共享" },
        "runtime": "service",
        "headless": false,
        "capabilities": capabilities,
        "hosts": hosts,
        "service": {
            "startupTimeoutMs": 5000,
            "shutdownTimeoutMs": 3000,
            "restartPolicy": "onFailure"
        },
        "platforms": {
            "macos": { "command": ["/bin/sh", command] },
            "linux": { "command": ["/bin/sh", command] }
        }
    });
    std::fs::write(
        manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_bundled_service_plugin_upgrade_and_escalation_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let user_dir = tmp.path().join("user-data");
    std::fs::create_dir_all(&user_dir).unwrap();

    // Simulate Apple TN2206 nested bundle layout:
    //   CrossPaste.app/Contents/Helpers/CrossMouse.app/Contents/MacOS/crossmouse
    //   CrossPaste.app/Contents/Resources/plugins/com.crosspaste.mouse/manifest.json
    let app_contents = tmp.path().join("CrossPaste.app").join("Contents");
    let helper_bin = app_contents
        .join("Helpers")
        .join("CrossMouse.app")
        .join("Contents")
        .join("MacOS")
        .join("crossmouse");
    let bundled_root = app_contents.join("Resources").join("plugins");
    let mouse_dir = bundled_root.join(OFFICIAL_CROSSMOUSE_PLUGIN_ID);
    std::fs::create_dir_all(helper_bin.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&mouse_dir).unwrap();

    let launch_marker = tmp.path().join("launches.log");
    let script = format!(
        r#"#!/bin/sh
printf 'started\n' >> "{marker}"
IFS= read -r _boot
printf '{{"type":"ready","hasSettingsUi":true,"summary":"ready"}}\n'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      exit 0
      ;;
  esac
done
"#,
        marker = launch_marker.display(),
    );
    std::fs::write(&helper_bin, script).unwrap();
    std::fs::set_permissions(&helper_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let rel_command = if cfg!(target_os = "macos") {
        "../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse"
    } else {
        // Non-macOS bundles keep executables inside the plugin directory.
        let local_bin = mouse_dir.join("crossmouse");
        std::fs::copy(&helper_bin, &local_bin).unwrap();
        std::fs::set_permissions(&local_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        "./crossmouse"
    };
    let manifest_path = mouse_dir.join(MANIFEST_FILE_NAME);
    write_bundled_manifest(
        &manifest_path,
        "0.1.0",
        rel_command,
        &["devices.read", "peer.psk", "clipboard.sync", "account.read"],
        &[],
    );

    // SAFETY: This integration test file runs a single test function in its own process.
    unsafe {
        std::env::set_var(BUNDLED_PLUGINS_DIR_ENV, &bundled_root);
    }

    // 1. First boot: discovered as AppBundled, disabled by default, zero process launches.
    let mut app1 = AppModule::new_with_pasteboard(make_bootstrap(&user_dir), None).unwrap();
    app1.start_with_mode(LaunchMode::Headless).await.unwrap();
    let plugins = app1.plugin_repository().reload().await;
    let found = plugins
        .iter()
        .find(|p| p.directory == mouse_dir)
        .expect("app-bundled CrossMouse must be discovered");
    assert_eq!(found.source, PluginSource::AppBundled);
    assert!(
        !found.enabled,
        "app-bundled plugin must default to disabled"
    );
    assert!(
        found.problem.is_none(),
        "unexpected problem: {:?}",
        found.problem
    );
    assert!(
        !user_dir
            .join("plugins")
            .join(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
            .exists(),
        "must not copy app-bundled plugin into user-writable plugins dir"
    );
    assert!(
        !launch_marker.exists(),
        "disabled app-bundled plugin must never launch"
    );

    // 2. Explicit enable launches service plugin into Running state and persists approval.
    let mut state_rx = app1.plugin_supervisor().subscribe_states();
    let approval = PluginEnableApproval::from_manifest(found.manifest.as_ref().unwrap());
    app1.plugin_repository()
        .set_enabled(&mouse_dir, true, Some(&approval))
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(s) = state_rx.borrow().get(&mouse_dir)
                && s.state == ServiceLifecycleState::Running
                && s.has_settings_ui
                && s.plugin_version == "0.1.0"
            {
                break;
            }
            state_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("app-bundled plugin did not reach Running state after explicit enable");
    app1.shutdown().await;

    // 3. Simulated host upgrade (0.1.0 -> 0.1.1, unchanged permissions): stays enabled and
    //    auto-starts on restart while updating the persisted SQLite approval version.
    write_bundled_manifest(
        &manifest_path,
        "0.1.1",
        rel_command,
        &["devices.read", "peer.psk", "clipboard.sync", "account.read"],
        &[],
    );
    let mut app2 = AppModule::new_with_pasteboard(make_bootstrap(&user_dir), None).unwrap();
    app2.start_with_mode(LaunchMode::Headless).await.unwrap();
    let mut state_rx2 = app2.plugin_supervisor().subscribe_states();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(s) = state_rx2.borrow().get(&mouse_dir)
                && s.state == ServiceLifecycleState::Running
                && s.plugin_version == "0.1.1"
            {
                break;
            }
            state_rx2.changed().await.unwrap();
        }
    })
    .await
    .expect("non-escalating app-bundled upgrade must stay enabled and auto-launch on restart");

    let approvals = PluginStateDao::new(app2.database().clone())
        .get_all_approvals()
        .unwrap();
    let persisted = approvals
        .iter()
        .find(|a| a.id == OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        .expect("persisted approval record must exist");
    assert_eq!(persisted.version, "0.1.1");
    app2.shutdown().await;

    let launches_before_escalation = std::fs::read_to_string(&launch_marker)
        .unwrap()
        .lines()
        .count();
    assert_eq!(launches_before_escalation, 2);

    // 4. Simulated host upgrade with permission expansion (new host): fails closed to disabled.
    write_bundled_manifest(
        &manifest_path,
        "0.2.0",
        rel_command,
        &["devices.read", "peer.psk", "clipboard.sync", "account.read"],
        &["extra.example.com"],
    );
    let mut app3 = AppModule::new_with_pasteboard(make_bootstrap(&user_dir), None).unwrap();
    app3.start_with_mode(LaunchMode::Headless).await.unwrap();
    let plugins3 = app3.plugin_repository().reload().await;
    let found3 = plugins3
        .iter()
        .find(|p| p.directory == mouse_dir)
        .expect("upgraded bundled plugin must still be discovered");
    assert!(!found3.enabled, "permission escalation must fail closed");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let launches_after_escalation = std::fs::read_to_string(&launch_marker)
        .unwrap()
        .lines()
        .count();
    assert_eq!(
        launches_after_escalation, launches_before_escalation,
        "fail-closed escalated plugin must not launch"
    );
    app3.shutdown().await;

    unsafe {
        std::env::remove_var(BUNDLED_PLUGINS_DIR_ENV);
    }
}
