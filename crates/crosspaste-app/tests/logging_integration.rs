//! Process-isolated integration test for `crosspaste_app::logging` + `ServiceHost` live
//! `enableDebugMode` reloading and clean file-handle detachment on shutdown.
//!
//! Kept in a dedicated integration test binary so installing the process-global `tracing`
//! subscriber never adds mutex contention or global state side effects to unit tests in
//! `crosspaste-app --lib`.

use std::fs;
use std::time::{Duration, Instant};

use crosspaste_app::app_lock::AppLock;
use crosspaste_app::bootstrap::{Bootstrap, SingleInstanceBootstrap};
use crosspaste_app::config::AppConfig;
use crosspaste_app::logging::{
    LOG_FILE_NAME, ShellLogLevel, active_log_file_path, emit_shell_log, flush, is_debug_mode,
};
use crosspaste_app::state::AppState;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions};
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

const TEST_NAME: &str =
    "service_host_writes_log_file_reloads_debug_mode_live_and_detaches_on_shutdown";
const CHILD_ENV: &str = "CROSSPASTE_LOGGING_INTEGRATION_CHILD";

#[test]
fn service_host_writes_log_file_reloads_debug_mode_live_and_detaches_on_shutdown() {
    // Isolate from any caller-provided `RUST_LOG` (e.g. `RUST_LOG=warn`) without using unsafe
    // in-process env mutation by re-executing this single test once with `RUST_LOG` cleared.
    if std::env::var_os("RUST_LOG").is_some() && std::env::var_os(CHILD_ENV).is_none() {
        let exe = std::env::current_exe().expect("resolve current test executable");
        let output = std::process::Command::new(exe)
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env_remove("RUST_LOG")
            .env(CHILD_ENV, "1")
            .output()
            .expect("spawn isolated logging integration test");
        assert!(
            output.status.success(),
            "isolated logging integration test failed (status: {}):\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }
    assert!(
        std::env::var_os("RUST_LOG").is_none(),
        "RUST_LOG must be cleared in isolated logging integration test"
    );

    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("logs").join(LOG_FILE_NAME);

    let mut app_lock = AppLock::new(dir.path());
    let lock_state = app_lock.acquire_lock();
    assert!(lock_state.acquired_lock);

    let mut config = AppConfig::default();
    config.sync.port = 0;
    config.sync.enable_discovery = false;
    config.pasteboard.listening = false;
    config.general.enable_auto_start_up = false;

    let bootstrap = Bootstrap {
        user_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
        app_instance_id: "logging-integration-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config,
        state: AppState::default(),
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, lock_state.first_launch);

    let mut host = ServiceHost::start_with_options(
        LaunchMode::Gui,
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard: None,
            allow_storage_migration: false,
            init_logging: true,
            register_native_messaging_host: false,
        },
    )
    .expect("host with file logging enabled should start");

    assert!(
        log_path.is_file(),
        "expected active log file at {}",
        log_path.display()
    );

    // Before toggling debug mode, info events land while debug events are filtered out.
    emit_shell_log(ShellLogLevel::Debug, "AboutTest", "shell-debug-before");
    emit_shell_log(ShellLogLevel::Info, "AboutTest", "shell-info-before");
    flush();
    let initial_content = fs::read_to_string(&log_path).unwrap();
    assert!(initial_content.contains("CrossPaste service host starting"));
    assert!(initial_content.contains("shell-info-before"));
    assert!(!initial_content.contains("shell-debug-before"));

    // Toggling `general.enable_debug_mode` (as triggered by the About logo 5-tap) must
    // dynamically reload the live filter to DEBUG without restarting.
    host.app()
        .unwrap()
        .config_manager()
        .update(|cfg| cfg.general.enable_debug_mode = true)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while !is_debug_mode() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        is_debug_mode(),
        "debug_mode_watcher must enable debug logging when enableDebugMode flips true"
    );

    emit_shell_log(ShellLogLevel::Debug, "AboutTest", "shell-debug-after-on");
    flush();
    let debug_content = fs::read_to_string(&log_path).unwrap();
    assert!(debug_content.contains("Updated runtime log level"));
    assert!(debug_content.contains("shell-debug-after-on"));

    // Toggling back off must revert to INFO level live.
    host.app()
        .unwrap()
        .config_manager()
        .update(|cfg| cfg.general.enable_debug_mode = false)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while is_debug_mode() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!is_debug_mode());

    emit_shell_log(ShellLogLevel::Debug, "AboutTest", "shell-debug-after-off");
    flush();
    let reverted_content = fs::read_to_string(&log_path).unwrap();
    assert!(!reverted_content.contains("shell-debug-after-off"));

    host.shutdown();
    assert!(
        active_log_file_path().is_none(),
        "shutdown must detach file logger to release OS file handle"
    );
    let final_content = fs::read_to_string(&log_path).unwrap();
    assert!(final_content.contains("CrossPaste service host stopped"));
}
