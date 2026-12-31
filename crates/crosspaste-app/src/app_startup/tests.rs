use std::fs;
#[cfg(target_os = "macos")]
use std::io;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::sync::Mutex;

#[cfg(windows)]
use crosspaste_core::app_info::APP_NAME;
#[cfg(target_os = "macos")]
use crosspaste_platform::macos_login_item as mac_login_item;
#[cfg(windows)]
use crosspaste_platform::windows_env as win_reg;

use crate::config::{AppConfig, ConfigManager};

use super::macos::reconcile_macos_login_item_with;
#[cfg(target_os = "macos")]
use super::macos::{combine_macos_disable_results, map_macos_enable_result};
use super::windows::reconcile_store_startup_with;
use super::*;

#[test]
fn macos_legacy_plist_detection_and_cleanup() {
    let home = tempfile::tempdir().unwrap();
    let service = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true);

    assert_eq!(
        service.legacy_plist_path(),
        home.path()
            .join("Library/LaunchAgents/com.crosspaste.mac.plist")
    );
    assert!(!service.has_legacy_launch_agent_plist());
    assert!(!service.cleanup_legacy_launch_agent_plist().unwrap());

    fs::create_dir_all(service.legacy_plist_path().parent().unwrap()).unwrap();
    fs::write(service.legacy_plist_path(), "<plist/>").unwrap();
    assert!(service.has_legacy_launch_agent_plist());

    assert!(service.cleanup_legacy_launch_agent_plist().unwrap());
    assert!(!service.has_legacy_launch_agent_plist());
    assert!(!service.legacy_plist_path().exists());

    // Cleaning up again when already absent is a no-op.
    assert!(!service.cleanup_legacy_launch_agent_plist().unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_unconfirmed_enable_preserves_legacy_plist_and_disable_surfaces_cleanup_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = true;
    let mgr = ConfigManager::for_user_dir(dir.path(), initial);

    // Unconfirmed post-register statuses (`NotFound` / `NotRegistered`) must return
    // `effective_enabled = None` so legacy plist migration and config remain intact for retry.
    for status in [
        mac_login_item::LoginItemStatus::NotFound,
        mac_login_item::LoginItemStatus::NotRegistered,
    ] {
        let mut legacy_present = true;
        let outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
            assert!(configured);
            reconcile_macos_login_item_with(
                configured,
                false,
                legacy_present,
                false,
                || map_macos_enable_result(Ok(status)),
                || panic!("should not query while attempting migration enable"),
                || legacy_present = false,
            )
        });
        assert_eq!(outcome.effective_enabled, None);
        assert!(outcome.rejection_message().is_some());
        assert!(legacy_present);
        assert!(mgr.current().general.enable_auto_start_up);
    }

    // Failing to delete a legacy LaunchAgent plist must surface as a disable failure rather
    // than falsely reporting success when `SMAppService.mainApp` is already unregistered.
    let home = tempfile::tempdir().unwrap();
    let service = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true);
    let agents_dir = service.legacy_plist_path().parent().unwrap();
    fs::create_dir_all(agents_dir).unwrap();
    fs::write(service.legacy_plist_path(), "<plist/>").unwrap();

    let err_outcome = combine_macos_disable_results(
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "permission denied",
        )),
        Ok(mac_login_item::LoginItemStatus::NotRegistered),
    );
    assert_eq!(err_outcome.effective_enabled, None);
    assert!(
        err_outcome
            .rejection_message()
            .unwrap()
            .contains("legacy macOS LaunchAgent plist")
    );

    let combined_outcome = combine_macos_disable_results(
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "permission denied",
        )),
        Ok(mac_login_item::LoginItemStatus::Enabled),
    );
    assert_eq!(combined_outcome.effective_enabled, Some(true));
    assert!(
        combined_outcome
            .rejection_message()
            .unwrap()
            .contains("legacy LaunchAgent plist")
    );

    // Also exercise the real read-only LaunchAgents directory path on non-root hosts.
    struct RestoreMode(PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }
    fs::set_permissions(agents_dir, fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = RestoreMode(agents_dir.to_path_buf());
    match service.cleanup_legacy_launch_agent_plist() {
        Err(err) => {
            assert!(service.legacy_plist_path().exists());
            let disable_outcome = combine_macos_disable_results(
                Err(err),
                Ok(mac_login_item::LoginItemStatus::NotRegistered),
            );
            assert!(disable_outcome.rejection_message().is_some());
        }
        Ok(true) => {
            // Root users bypass POSIX directory mode 0o555; deterministic error propagation is
            // already exercised by the `combine_macos_disable_results` assertions above.
            assert!(!service.legacy_plist_path().exists());
        }
        Ok(false) => panic!("legacy plist existed before cleanup"),
    }
}

#[test]
fn macos_login_item_reconciliation_migrates_legacy_and_respects_os_consent() {
    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = true;
    let mgr = ConfigManager::for_user_dir(dir.path(), initial);

    // 1. Upgrade from legacy LaunchAgent (user had not disabled it in System Settings):
    //    registers SMAppService.mainApp and deletes the legacy plist once authoritative.
    let mut legacy_present = true;
    let mut registered = false;
    let migrate_ok = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(configured);
        reconcile_macos_login_item_with(
            configured,
            false,
            legacy_present,
            false,
            || {
                registered = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || panic!("should register during legacy migration"),
            || legacy_present = false,
        )
    });
    assert!(registered);
    assert!(!legacy_present);
    assert_eq!(migrate_ok.effective_enabled, Some(true));
    assert!(mgr.current().general.enable_auto_start_up);

    // 2. Routine startup after user disables CrossPaste in macOS System Settings:
    //    observes `false` and reconciles config without pushing enable back.
    let mut pushed_enable = false;
    let obs_disabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(configured);
        reconcile_macos_login_item_with(
            configured,
            false,
            false,
            false,
            || {
                pushed_enable = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(false),
            || panic!("no legacy plist to remove"),
        )
    });
    assert!(!pushed_enable);
    assert_eq!(obs_disabled.effective_enabled, Some(false));
    assert!(!mgr.current().general.enable_auto_start_up);

    // 3. User re-enables CrossPaste in macOS System Settings: routine startup observes `true`
    //    and reconciles config back to `true`.
    let obs_reenabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(!configured);
        reconcile_macos_login_item_with(
            configured,
            false,
            false,
            false,
            || panic!("should not push enable when configured is false"),
            || Ok(true),
            || panic!("no legacy plist to remove"),
        )
    });
    assert_eq!(obs_reenabled.effective_enabled, Some(true));
    assert!(mgr.current().general.enable_auto_start_up);

    // 4. Upgrade when user previously toggled the legacy LaunchAgent OFF in System Settings
    //    (`legacy_plist_denied_by_user = true`): deletes the legacy plist so the developer
    //    name entry disappears, respects user consent (no register push), and reconciles off.
    let mut denied_legacy_present = true;
    let mut pushed_when_denied = false;
    let denied_outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(configured);
        reconcile_macos_login_item_with(
            configured,
            false,
            denied_legacy_present,
            true,
            || {
                pushed_when_denied = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(false),
            || denied_legacy_present = false,
        )
    });
    assert!(!pushed_when_denied);
    assert!(!denied_legacy_present);
    assert_eq!(denied_outcome.effective_enabled, Some(false));
    assert!(!mgr.current().general.enable_auto_start_up);

    // 5. Legacy migration hitting a transient SMAppService error preserves the legacy plist
    //    and `enable_auto_start_up = true` so the next launch retries cleanly.
    mgr.update(|c| c.general.enable_auto_start_up = true)
        .unwrap();
    let mut retry_legacy_present = true;
    let transient_fail = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        reconcile_macos_login_item_with(
            configured,
            false,
            retry_legacy_present,
            false,
            || LaunchAtLoginSyncOutcome::failed(true, None, "transient XPC error"),
            || panic!("should not query while attempting migration enable"),
            || retry_legacy_present = false,
        )
    });
    assert!(transient_fail.rejection_message().is_some());
    assert!(retry_legacy_present);
    assert!(mgr.current().general.enable_auto_start_up);

    // 6. Legacy migration returning RequiresApproval deletes the legacy plist and reconciles
    //    config to `false` with an actionable approval message.
    let approval_outcome = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(configured);
        reconcile_macos_login_item_with(
            configured,
            false,
            retry_legacy_present,
            false,
            || {
                LaunchAtLoginSyncOutcome::blocked(
                    true,
                    false,
                    LaunchAtLoginBlockedReason::RequiresApproval,
                )
            },
            || panic!("should retry migration while legacy plist remains"),
            || retry_legacy_present = false,
        )
    });
    assert!(!retry_legacy_present);
    assert_eq!(approval_outcome.effective_enabled, Some(false));
    assert!(
        approval_outcome
            .rejection_message()
            .unwrap()
            .contains("System Settings > General > Login Items & Extensions")
    );
    assert!(!mgr.current().general.enable_auto_start_up);

    // 7. Brand-new first launch with `configured = true` registers SMAppService.mainApp once.
    let mut first_registered = false;
    let first_outcome = reconcile_macos_login_item_with(
        true,
        true,
        false,
        false,
        || {
            first_registered = true;
            LaunchAtLoginSyncOutcome::applied(true)
        },
        || panic!("should not fall back to read-only query on first launch"),
        || panic!("no legacy plist on brand-new install"),
    );
    assert!(first_registered);
    assert_eq!(first_outcome.effective_enabled, Some(true));

    // 8. Upgrade when user had disabled auto-start (`configured = false`) deletes stale
    //    legacy plist without registering.
    let mut off_registered = false;
    let mut off_cleaned = false;
    let off_outcome = reconcile_macos_login_item_with(
        false,
        false,
        true,
        false,
        || {
            off_registered = true;
            LaunchAtLoginSyncOutcome::applied(true)
        },
        || Ok(false),
        || off_cleaned = true,
    );
    assert!(!off_registered);
    assert!(off_cleaned);
    assert_eq!(off_outcome.effective_enabled, Some(false));
}

#[test]
fn non_production_and_unbundled_macos_service_guards() {
    let home = tempfile::tempdir().unwrap();
    let macos = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, false);
    let plist_path = macos.legacy_plist_path().to_path_buf();
    fs::create_dir_all(plist_path.parent().unwrap()).unwrap();
    fs::write(&plist_path, "existing").unwrap();

    // Debug / non-production wrapper is always a complete no-op.
    let dev = DesktopAppStartUpService::with_macos(
        false,
        MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, true),
    );
    assert_eq!(
        dev.sync_on_startup(true, true),
        LaunchAtLoginSyncOutcome::applied(true)
    );
    assert_eq!(
        dev.follow_config_checked(true),
        LaunchAtLoginSyncOutcome::applied(true)
    );
    assert_eq!(dev.query_os_auto_start_up(), None);
    assert!(!dev.is_auto_start_up());
    dev.remove_auto_start_up();
    assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");

    // Production wrapper running outside a `.app` bundle never touches host login items or
    // deletes legacy plists on startup, and rejects explicit toggles with a clear error on macOS.
    let unbundled_prod = DesktopAppStartUpService::with_macos(true, macos);
    assert_eq!(
        unbundled_prod.sync_on_startup(true, true),
        LaunchAtLoginSyncOutcome::applied(true)
    );
    assert_eq!(unbundled_prod.query_os_auto_start_up(), None);
    assert!(!unbundled_prod.is_auto_start_up());
    assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");

    #[cfg(target_os = "macos")]
    {
        let enable_err = unbundled_prod.follow_config_checked(true);
        assert!(
            enable_err
                .rejection_message()
                .unwrap()
                .contains(".app bundle")
        );
        let disable_err = unbundled_prod.follow_config_checked(false);
        assert!(
            disable_err
                .rejection_message()
                .unwrap()
                .contains(".app bundle")
        );
        assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");
    }
}

#[test]
fn sync_launch_at_login_reads_latest_committed_config_under_lock() {
    use std::sync::Arc;
    use std::sync::mpsc;

    use crate::config::AppConfig;

    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = true;
    let mgr = Arc::new(ConfigManager::for_user_dir(dir.path(), initial));

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let applied = Arc::new(Mutex::new(Vec::<bool>::new()));

    let mgr_a = mgr.clone();
    let applied_a = applied.clone();
    let t1 = std::thread::spawn(move || {
        sync_launch_at_login_on_startup_with(&mgr_a, |enabled| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            applied_a.lock().unwrap().push(enabled);
            LaunchAtLoginSyncOutcome::applied(enabled)
        });
    });

    // Wait until first sync holds the lock, then commit `false` and start a second sync.
    entered_rx.recv().unwrap();
    mgr.update(|c| c.general.enable_auto_start_up = false)
        .unwrap();

    let mgr_b = mgr.clone();
    let applied_b = applied.clone();
    let t2 = std::thread::spawn(move || {
        sync_launch_at_login_on_startup_with(&mgr_b, |enabled| {
            applied_b.lock().unwrap().push(enabled);
            LaunchAtLoginSyncOutcome::applied(enabled)
        });
    });

    release_tx.send(()).unwrap();
    t1.join().unwrap();
    t2.join().unwrap();

    // Final applied state must match the latest committed config (`false`), never the older
    // `true` value out of order.
    assert_eq!(*applied.lock().unwrap(), vec![true, false]);
}

#[test]
fn store_startup_reconciliation_respects_os_reenable_and_migrates_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = true;
    let mgr = ConfigManager::for_user_dir(dir.path(), initial);

    // 1. User disabled StartupTask in Task Manager before launching CrossPaste: routine
    // startup observes `false` from OS and reconciles config to `false` without pushing to OS.
    let mut pushed_enable = false;
    let obs_disabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        reconcile_store_startup_with(
            configured,
            false,
            false,
            || {
                pushed_enable = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(false),
            || panic!("no legacy run entry to remove"),
        )
    });
    assert!(!pushed_enable);
    assert_eq!(obs_disabled.effective_enabled, Some(false));
    assert!(!mgr.current().general.enable_auto_start_up);

    // 2. User re-enables CrossPaste in Windows Settings > Apps > Startup. Next routine launch
    // observes `true` from OS, reconciles config back to `true`, and never disables the task.
    let mut pushed_again = false;
    let obs_reenabled = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(!configured);
        reconcile_store_startup_with(
            configured,
            false,
            false,
            || {
                pushed_again = true;
                LaunchAtLoginSyncOutcome::applied(true)
            },
            || Ok(true),
            || panic!("no legacy run entry to remove"),
        )
    });
    assert!(!pushed_again);
    assert_eq!(obs_reenabled.effective_enabled, Some(true));
    assert!(mgr.current().general.enable_auto_start_up);

    // 3. Legacy Store Run migration experiencing a transient WinRT error preserves the legacy
    // Run entry and config `true` so the next launch retries and deletes it once succeeded.
    let mut legacy_run_present = true;
    let transient_fail = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        reconcile_store_startup_with(
            configured,
            false,
            legacy_run_present,
            || LaunchAtLoginSyncOutcome::failed(true, None, "transient WinRT error"),
            || panic!("should not query while attempting migration enable"),
            || legacy_run_present = false,
        )
    });
    assert!(transient_fail.rejection_message().is_some());
    assert!(legacy_run_present);
    assert!(mgr.current().general.enable_auto_start_up);

    let retry_ok = sync_launch_at_login_on_startup_with(&mgr, |configured| {
        assert!(configured);
        reconcile_store_startup_with(
            configured,
            false,
            legacy_run_present,
            || LaunchAtLoginSyncOutcome::applied(true),
            || panic!("should retry enable while legacy run entry remains"),
            || legacy_run_present = false,
        )
    });
    assert!(retry_ok.rejection_message().is_none());
    assert!(!legacy_run_present);
    assert!(mgr.current().general.enable_auto_start_up);

    // 4. Brand-new first launch with `configured = true` pushes enable once.
    let mut called_enable = false;
    let first_outcome = reconcile_store_startup_with(
        true,
        true,
        false,
        || {
            called_enable = true;
            LaunchAtLoginSyncOutcome::applied(true)
        },
        || panic!("should not fall back to read-only query when enabling"),
        || panic!("no legacy run entry on brand-new install"),
    );
    assert!(called_enable);
    assert_eq!(first_outcome.effective_enabled, Some(true));

    // 5. Upgrade when user had disabled auto-start (`configured = false`) removes legacy Run
    // without pushing enable.
    let mut called_enable_when_off = false;
    let mut cleaned_legacy_when_off = false;
    let off_outcome = reconcile_store_startup_with(
        false,
        false,
        true,
        || {
            called_enable_when_off = true;
            LaunchAtLoginSyncOutcome::applied(true)
        },
        || Ok(false),
        || cleaned_legacy_when_off = true,
    );
    assert!(!called_enable_when_off);
    assert!(cleaned_legacy_when_off);
    assert_eq!(off_outcome.effective_enabled, Some(false));
}

#[test]
fn concurrent_explicit_updates_never_clobber_or_misreport_success() {
    use std::sync::Arc;
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = true;
    let mgr = Arc::new(ConfigManager::for_user_dir(dir.path(), initial));

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let seen_requests = Arc::new(Mutex::new(Vec::<bool>::new()));

    let mgr_a = mgr.clone();
    let seen_a = seen_requests.clone();
    let t_a = std::thread::spawn(move || {
        update_launch_at_login_atomically_with(
            &mgr_a,
            true,
            true,
            |_| {},
            || Some(false),
            |req| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                seen_a.lock().unwrap().push(req);
                LaunchAtLoginSyncOutcome::blocked(
                    req,
                    false,
                    LaunchAtLoginBlockedReason::DisabledByUser,
                )
            },
        )
        .unwrap()
        .2
    });

    // Wait until request A holds the sync lock, then issue concurrent request B (`true`).
    entered_rx.recv().unwrap();
    let mgr_b = mgr.clone();
    let seen_b = seen_requests.clone();
    let t_b = std::thread::spawn(move || {
        update_launch_at_login_atomically_with(
            &mgr_b,
            true,
            true,
            |_| {},
            || Some(false),
            |req| {
                seen_b.lock().unwrap().push(req);
                LaunchAtLoginSyncOutcome::blocked(
                    req,
                    false,
                    LaunchAtLoginBlockedReason::DisabledByUser,
                )
            },
        )
        .unwrap()
        .2
    });

    release_tx.send(()).unwrap();
    let out_a = t_a.join().unwrap();
    let out_b = t_b.join().unwrap();

    // Both callers must observe their explicit `true` request and receive rejection, never
    // seeing A's reconciled `false` and falsely succeeding.
    assert_eq!(*seen_requests.lock().unwrap(), vec![true, true]);
    assert!(out_a.rejection_message().is_some());
    assert!(out_b.rejection_message().is_some());
    assert!(!mgr.current().general.enable_auto_start_up);

    // Policy-enforced disable is rejected without altering config or other patch fields.
    mgr.update(|c| c.general.enable_auto_start_up = true)
        .unwrap();
    let (_, cfg_after_reject, blocked_disable) = update_launch_at_login_atomically_with(
        &mgr,
        false,
        true,
        |c| c.general.enable_debug_mode = true,
        || Some(true),
        |req| {
            assert!(!req);
            LaunchAtLoginSyncOutcome::blocked(
                false,
                true,
                LaunchAtLoginBlockedReason::EnabledByPolicy,
            )
        },
    )
    .unwrap();
    assert!(blocked_disable.rejection_message().is_some());
    assert!(cfg_after_reject.general.enable_auto_start_up);
    assert!(!cfg_after_reject.general.enable_debug_mode);

    // Transient OS failure with unknown state leaves prior config value intact.
    let (_, cfg_after_err, err_outcome) = update_launch_at_login_atomically_with(
        &mgr,
        false,
        true,
        |_| {},
        || Some(true),
        |req| {
            assert!(!req);
            LaunchAtLoginSyncOutcome::failed(false, None, "WinRT failure")
        },
    )
    .unwrap();
    assert_eq!(
        err_outcome.rejection_message().as_deref(),
        Some("WinRT failure")
    );
    assert!(cfg_after_err.general.enable_auto_start_up);
}

#[test]
fn explicit_update_rolls_back_os_state_when_config_persist_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut initial = AppConfig::default();
    initial.general.enable_auto_start_up = false;
    let mgr = ConfigManager::for_user_dir(dir.path(), initial);

    // Place a directory at `config.json` so atomic config persistence deterministically fails
    // across Unix (including root CI) and Windows.
    fs::create_dir(dir.path().join("config.json")).unwrap();

    let mut os_calls = Vec::new();
    let err = update_launch_at_login_atomically_with(
        &mgr,
        true,
        true,
        |_| {},
        || Some(false),
        |enabled| {
            os_calls.push(enabled);
            LaunchAtLoginSyncOutcome::applied(enabled)
        },
    )
    .unwrap_err();
    assert_eq!(os_calls, vec![true, false]);
    assert!(!mgr.current().general.enable_auto_start_up);
    assert!(!err.to_string().contains("also failed to roll back"));

    // When rollback itself fails, surface both the persistence and rollback failure details.
    let mut rollback_fail_calls = Vec::new();
    let combined_err = update_launch_at_login_atomically_with(
        &mgr,
        true,
        true,
        |_| {},
        || Some(false),
        |enabled| {
            rollback_fail_calls.push(enabled);
            if enabled {
                LaunchAtLoginSyncOutcome::applied(true)
            } else {
                LaunchAtLoginSyncOutcome::failed(false, None, "rollback WinRT error")
            }
        },
    )
    .unwrap_err();
    assert_eq!(rollback_fail_calls, vec![true, false]);
    assert!(combined_err.to_string().contains(
        "also failed to roll back OS launch-at-login state to false: rollback WinRT error"
    ));
}

#[test]
fn windows_microsoft_store_path_detection() {
    assert!(is_windows_microsoft_store_path(Path::new(
        r"C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_1.0\CrossPaste.exe"
    )));
    assert!(is_windows_microsoft_store_path(Path::new(
        r"\\?\c:\program files\windowsapps\CrossPaste\CrossPaste.exe"
    )));
    // Secondary MSIX package volumes (non-system drives and custom package volumes).
    assert!(is_windows_microsoft_store_path(Path::new(
        r"D:\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
    )));
    assert!(is_windows_microsoft_store_path(Path::new(
        r"\\?\E:\StoreApps\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
    )));
    assert!(!is_windows_microsoft_store_path(Path::new(
        r"C:\Program Files\WindowsAppsOther\CrossPaste.exe"
    )));
    assert!(!is_windows_microsoft_store_path(Path::new(
        r"C:\Program Files\CrossPaste\CrossPaste.exe"
    )));
    assert!(!is_windows_microsoft_store_path(Path::new(
        r"D:\Apps\CrossPaste\CrossPaste.exe"
    )));
    // Byte offset 28 falls inside a multi-byte UTF-8 character; must not panic.
    assert!(!is_windows_microsoft_store_path(Path::new(
        r"C:\Users\张三\Desktop\跨平台工具\CrossPaste.Windows.exe"
    )));
}

#[test]
fn windows_expected_reg_value_and_startup_task_for_standard_and_store_installs() {
    let standard =
        WindowsAppStartUpService::new(r"C:\Program Files\CrossPaste\CrossPaste.exe", false);
    assert_eq!(
        standard.expected_reg_value(),
        Some(r#""C:\Program Files\CrossPaste\CrossPaste.exe" --minimize"#.to_owned())
    );
    assert_eq!(standard.startup_task_id(), None);

    let store = WindowsAppStartUpService::new(
        r"C:\Program Files\WindowsApps\CrossPaste\CrossPaste.exe",
        true,
    );
    assert_eq!(store.expected_reg_value(), None);
    assert_eq!(store.startup_task_id(), Some(WINDOWS_STORE_STARTUP_TASK_ID));
}

#[test]
fn windows_legacy_store_run_value_detection() {
    assert!(is_legacy_windows_store_run_value(
        r"explorer.exe shell:appsFolder\ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc!CrossPaste"
    ));
    assert!(is_legacy_windows_store_run_value(
        r"  EXPLORER.EXE SHELL:APPSFOLDER\SHENZHENCOMPILEFUTURETECH.CROSSPASTE_GPHSK9MRJNCZC!Crosspaste  "
    ));
    assert!(is_legacy_windows_store_run_value(
        r#""C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
    ));
    assert!(is_legacy_windows_store_run_value(
        r"C:\Program Files\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_2.3.0.0_x64__gphsk9mrjnczc\CrossPaste.exe"
    ));
    // Secondary-volume Store installs written by 3.0.0 non-Store fallback path.
    assert!(is_legacy_windows_store_run_value(
        r#""D:\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
    ));
    assert!(is_legacy_windows_store_run_value(
        r#""E:\CustomStore\WindowsApps\ShenzhenCompileFutureTech.CrossPaste_3.0.0.0_x64__gphsk9mrjnczc\CrossPaste.exe" --minimize"#
    ));
    assert!(!is_legacy_windows_store_run_value(
        r#""C:\Program Files\CrossPaste\CrossPaste.exe" --minimize"#
    ));
    assert!(!is_legacy_windows_store_run_value(
        r#""D:\Portable\CrossPaste\CrossPaste.exe" --minimize"#
    ));
    assert!(!is_legacy_windows_store_run_value(
        r#""C:\Users\alice\AppData\Local\Programs\CrossPaste\CrossPaste.exe" --minimize"#
    ));
    assert!(!is_legacy_windows_store_run_value(""));
}

#[cfg(windows)]
#[test]
fn windows_registry_round_trip_and_production_gating() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let test_subkey = format!(
        r"Software\CrossPaste\TestAutoStartup-{}-{nanos}",
        std::process::id()
    );
    struct CleanupKey(String);
    impl Drop for CleanupKey {
        fn drop(&mut self) {
            win_reg::delete_hkcu_key(&self.0);
        }
    }
    let _cleanup = CleanupKey(test_subkey.clone());

    let exe = r"C:\Program Files\CrossPaste\CrossPaste.exe";
    let service =
        WindowsAppStartUpService::with_registry_target(test_subkey.clone(), APP_NAME, exe, false);

    assert!(!service.is_auto_start_up());
    service.follow_config(true);
    assert!(service.is_auto_start_up());
    assert_eq!(
        win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
        Some(format!(r#""{exe}" --minimize"#))
    );

    // Stale/legacy entry is updated by `make_auto_start_up` and cleaned up by `remove_auto_start_up`.
    win_reg::write_hkcu_string(&test_subkey, APP_NAME, r"C:\Old\CrossPaste.exe").unwrap();
    assert!(!service.is_auto_start_up());
    service.remove_auto_start_up();
    assert_eq!(
        win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
        None
    );

    // Non-production wrapper is a no-op; production wrapper delegates.
    let dev = DesktopAppStartUpService::with_windows(
        false,
        WindowsAppStartUpService::with_registry_target(test_subkey.clone(), APP_NAME, exe, false),
    );
    dev.follow_config(true);
    assert!(!dev.is_auto_start_up());
    assert_eq!(
        win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
        None
    );

    let prod = DesktopAppStartUpService::with_windows(
        true,
        WindowsAppStartUpService::with_registry_target(test_subkey.clone(), APP_NAME, exe, false),
    );
    prod.follow_config(true);
    assert!(prod.is_auto_start_up());
    prod.follow_config(false);
    assert!(!prod.is_auto_start_up());

    // Store cleanup deletes legacy Store Run entries while leaving standalone Run entries alone.
    let store = WindowsAppStartUpService::with_registry_target(
        test_subkey.clone(),
        APP_NAME,
        r"C:\Program Files\WindowsApps\CrossPaste\CrossPaste.exe",
        true,
    );
    win_reg::write_hkcu_string(
        &test_subkey,
        APP_NAME,
        r"explorer.exe shell:appsFolder\ShenzhenCompileFutureTech.CrossPaste_gphsk9mrjnczc!CrossPaste",
    )
    .unwrap();
    store.cleanup_legacy_store_run_entry();
    assert_eq!(
        win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
        None
    );

    let standalone_cmd = format!(r#""{exe}" --minimize"#);
    win_reg::write_hkcu_string(&test_subkey, APP_NAME, &standalone_cmd).unwrap();
    store.cleanup_legacy_store_run_entry();
    assert_eq!(
        win_reg::read_hkcu_string(&test_subkey, APP_NAME).unwrap(),
        Some(standalone_cmd)
    );
}

/// Matches Kotlin `LinuxAppStartUpService.makeAutoStartUp` (`DesktopAppStartUpService.kt:309-334`).
#[test]
fn linux_autostart_desktop_matches_kotlin_format() {
    let home = tempfile::tempdir().unwrap();
    let exe = Path::new("/opt/crosspaste/bin/crosspaste-linux");
    let service = LinuxAppStartUpService::new(home.path(), exe);

    assert!(!service.is_auto_start_up());
    service.make_auto_start_up();
    assert!(service.is_auto_start_up());

    let expected = "\
[Desktop Entry]
Type=Application
Name=CrossPaste
Exec=/opt/crosspaste/bin/crosspaste-linux --minimize
Categories=Utility;
Terminal=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Delay=10
X-MATE-Autostart-Delay=10
X-KDE-autostart-after=panel";
    assert_eq!(
        service.desktop_file_path(),
        home.path().join(".config/autostart/crosspaste.desktop")
    );
    assert_eq!(
        fs::read_to_string(service.desktop_file_path()).unwrap(),
        expected
    );

    // Refreshes stale CrossPaste-managed entries (e.g. Kotlin upgrade or moved AppImage)
    // while preserving desktop-environment disable flags (`Hidden=true`,
    // `X-GNOME-Autostart-enabled=false`).
    fs::write(
        service.desktop_file_path(),
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=CrossPaste\n\
         Exec=/usr/lib/crosspaste/bin/CrossPaste --minimize\n\
         Categories=Utility\n\
         Hidden=true\n\
         X-GNOME-Autostart-enabled=false\n",
    )
    .unwrap();
    service.make_auto_start_up();
    assert_eq!(
        fs::read_to_string(service.desktop_file_path()).unwrap(),
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=CrossPaste\n\
         Exec=/opt/crosspaste/bin/crosspaste-linux --minimize\n\
         Categories=Utility;\n\
         Hidden=true\n\
         X-GNOME-Autostart-enabled=false\n"
    );

    // Does not overwrite unrelated custom files.
    fs::write(service.desktop_file_path(), "custom").unwrap();
    service.make_auto_start_up();
    assert_eq!(
        fs::read_to_string(service.desktop_file_path()).unwrap(),
        "custom"
    );

    service.follow_config(false);
    assert!(!service.is_auto_start_up());
    service.remove_auto_start_up();
    assert!(!service.is_auto_start_up());
}

/// Strict freedesktop Desktop Entry `string` value unescaper (matching GLib `GKeyFile`):
/// only `\s`, `\n`, `\t`, `\r`, and `\\` are valid escape sequences.
fn unescape_desktop_entry_string(raw: &str) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            other => return Err(format!("invalid Desktop Entry escape: \\{other:?}")),
        }
    }
    Ok(out)
}

/// Parses a decoded freedesktop `Exec` command string into argv tokens (with `%%` → `%`).
fn parse_desktop_exec_args(exec_value: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quotes = false;
    let mut chars = exec_value.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => in_quotes = false,
                '\\' => match chars.next() {
                    Some(esc @ ('"' | '`' | '$' | '\\')) => current.push(esc),
                    other => return Err(format!("invalid Exec quote escape: \\{other:?}")),
                },
                '%' => {
                    if chars.next() != Some('%') {
                        return Err("unescaped % field code in Exec".into());
                    }
                    current.push('%');
                }
                _ => current.push(ch),
            }
        } else {
            match ch {
                '"' => {
                    in_quotes = true;
                    in_token = true;
                }
                c if c.is_ascii_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '%' => {
                    if chars.next() != Some('%') {
                        return Err("unescaped % field code in Exec".into());
                    }
                    in_token = true;
                    current.push('%');
                }
                _ => {
                    in_token = true;
                    current.push(ch);
                }
            }
        }
    }
    if in_quotes {
        return Err("unterminated quote in Exec".into());
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

#[test]
fn linux_autostart_quotes_spaces_and_escapes_special_exec_chars() {
    let cases = [
        "/opt/crosspaste/bin/crosspaste-linux",
        "/home/user/My Apps/100%$CrossPaste/crosspaste-linux",
        r#"/home/user/a\b"c`d'e/crosspaste-linux"#,
        "/home/user/tab\there/100%/crosspaste-linux",
    ];

    for raw_exe in cases {
        let config_dir = tempfile::tempdir().unwrap();
        let service = LinuxAppStartUpService::with_config_dir(config_dir.path(), raw_exe);
        service.make_auto_start_up();
        let content = fs::read_to_string(service.desktop_file_path()).unwrap();
        let raw_exec = content
            .lines()
            .find_map(|line| line.strip_prefix("Exec="))
            .expect("Exec= line missing");

        // Layer 2 (GKeyFile string unescape) -> Layer 1 (Exec argument unquote)
        let decoded_string = unescape_desktop_entry_string(raw_exec)
            .unwrap_or_else(|e| panic!("GKeyFile rejected {raw_exec:?}: {e}"));
        let argv = parse_desktop_exec_args(&decoded_string)
            .unwrap_or_else(|e| panic!("Exec parser rejected {decoded_string:?}: {e}"));
        assert_eq!(argv, vec![raw_exe.to_owned(), "--minimize".to_owned()]);
    }

    // Verify the exact serialized form for `$` + `%` + spaces includes double-backslash `\\$`.
    let config_dir = tempfile::tempdir().unwrap();
    let exe = Path::new("/home/user/My Apps/100%$CrossPaste/crosspaste-linux");
    let service = LinuxAppStartUpService::with_config_dir(config_dir.path(), exe);
    service.make_auto_start_up();
    let content = fs::read_to_string(service.desktop_file_path()).unwrap();
    assert!(
        content.contains(
            "Exec=\"/home/user/My Apps/100%%\\\\$CrossPaste/crosspaste-linux\" --minimize"
        )
    );
}

#[test]
fn linux_autostart_production_gating_delegates_and_dev_is_noop() {
    let home = tempfile::tempdir().unwrap();
    let dev = DesktopAppStartUpService::with_linux(
        false,
        LinuxAppStartUpService::new(home.path(), "/usr/bin/crosspaste-linux"),
    );
    dev.follow_config(true);
    assert!(!dev.is_auto_start_up());
    assert!(
        !home
            .path()
            .join(".config/autostart/crosspaste.desktop")
            .exists()
    );

    let prod = DesktopAppStartUpService::with_linux(
        true,
        LinuxAppStartUpService::new(home.path(), "/usr/bin/crosspaste-linux"),
    );
    prod.follow_config(true);
    assert!(prod.is_auto_start_up());
    assert!(
        home.path()
            .join(".config/autostart/crosspaste.desktop")
            .exists()
    );

    prod.follow_config(false);
    assert!(!prod.is_auto_start_up());
    assert!(
        !home
            .path()
            .join(".config/autostart/crosspaste.desktop")
            .exists()
    );
}

#[test]
fn linux_persistent_executable_prefers_validated_appimage_path() {
    let dir = tempfile::tempdir().unwrap();
    let appdir = dir.path().join("appimage_extracted");
    let inner_bin = appdir.join("usr/bin/crosspaste-linux");
    fs::create_dir_all(inner_bin.parent().unwrap()).unwrap();
    fs::write(&inner_bin, b"inner").unwrap();

    let outer_appimage = dir.path().join("CrossPaste-3.0.0.AppImage");
    fs::write(&outer_appimage, b"appimage").unwrap();

    // Valid APPIMAGE + APPDIR containing current_exe -> returns outer APPIMAGE
    assert_eq!(
        resolve_linux_persistent_executable(
            &inner_bin,
            Some(outer_appimage.as_os_str()),
            Some(appdir.as_os_str()),
        ),
        outer_appimage
    );

    // Unrelated executable outside APPDIR -> ignores APPIMAGE
    let other_bin = dir.path().join("other/crosspaste-linux");
    fs::create_dir_all(other_bin.parent().unwrap()).unwrap();
    fs::write(&other_bin, b"other").unwrap();
    assert_eq!(
        resolve_linux_persistent_executable(
            &other_bin,
            Some(outer_appimage.as_os_str()),
            Some(appdir.as_os_str()),
        ),
        other_bin
    );

    // Missing or relative APPIMAGE -> falls back to current_exe
    assert_eq!(
        resolve_linux_persistent_executable(
            &inner_bin,
            Some(std::ffi::OsStr::new("relative.AppImage")),
            Some(appdir.as_os_str()),
        ),
        inner_bin
    );
    assert_eq!(
        resolve_linux_persistent_executable(&inner_bin, None, Some(appdir.as_os_str())),
        inner_bin
    );

    // Extract-and-run detection: `appimage_extracted_*` dir or truthy env preserves flag,
    // while FUSE `.mount_*` without env omits it.
    let extracted_dir = dir.path().join("appimage_extracted_abc123");
    let extracted_bin = extracted_dir.join("usr/bin/crosspaste-linux");
    fs::create_dir_all(extracted_bin.parent().unwrap()).unwrap();
    fs::write(&extracted_bin, b"inner").unwrap();
    let extracted_info = resolve_linux_persistent_executable_info(
        &extracted_bin,
        Some(outer_appimage.as_os_str()),
        Some(extracted_dir.as_os_str()),
        None,
    );
    assert!(extracted_info.is_appimage);
    assert!(extracted_info.appimage_extract_and_run);

    let mount_dir = dir.path().join(".mount_CrossP123");
    let mount_bin = mount_dir.join("usr/bin/crosspaste-linux");
    fs::create_dir_all(mount_bin.parent().unwrap()).unwrap();
    fs::write(&mount_bin, b"inner").unwrap();
    let mount_info = resolve_linux_persistent_executable_info(
        &mount_bin,
        Some(outer_appimage.as_os_str()),
        Some(mount_dir.as_os_str()),
        None,
    );
    assert!(mount_info.is_appimage);
    assert!(!mount_info.appimage_extract_and_run);

    let mount_with_env = resolve_linux_persistent_executable_info(
        &mount_bin,
        Some(outer_appimage.as_os_str()),
        Some(mount_dir.as_os_str()),
        Some(std::ffi::OsStr::new("1")),
    );
    assert!(mount_with_env.appimage_extract_and_run);

    // Autostart desktop entry includes `--appimage-extract-and-run` only when enabled.
    let cfg = tempfile::tempdir().unwrap();
    let svc = LinuxAppStartUpService::with_config_dir(cfg.path(), &outer_appimage)
        .with_appimage_extract_and_run(true);
    svc.make_auto_start_up();
    let content = fs::read_to_string(svc.desktop_file_path()).unwrap();
    assert!(content.contains("--appimage-extract-and-run --minimize"));
}

#[test]
fn sync_launch_at_login_with_state_retries_after_first_launch_failure_and_clears_on_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_mgr = ConfigManager::for_user_dir(dir.path(), AppConfig::default());
    let state_mgr =
        crate::state::StateManager::for_user_dir(dir.path(), crate::state::AppState::default());

    // Launch #1 (brand-new first launch, e.g. from DMG/Translocation): registration fails with no
    // authoritative OS state -> preserve `enable_auto_start_up = true` and persist pending retry.
    let mut launch1_initial_flag = None;
    let outcome1 = sync_launch_at_login_on_startup_with_state_using(
        &cfg_mgr,
        &state_mgr,
        true,
        |enabled, attempt_initial| {
            launch1_initial_flag = Some(attempt_initial);
            LaunchAtLoginSyncOutcome::failed(enabled, None, "translocated app bundle")
        },
    );
    assert_eq!(launch1_initial_flag, Some(true));
    assert_eq!(outcome1.effective_enabled, None);
    assert!(cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );

    // Launch #2 (`is_first_launch = false`, after moving to `/Applications`): pending retry flag
    // re-enables initial registration attempt; once OS confirms `Enabled`, retry flag clears.
    let mut launch2_initial_flag = None;
    let outcome2 = sync_launch_at_login_on_startup_with_state_using(
        &cfg_mgr,
        &state_mgr,
        false,
        |_, attempt_initial| {
            launch2_initial_flag = Some(attempt_initial);
            LaunchAtLoginSyncOutcome::applied(true)
        },
    );
    assert_eq!(launch2_initial_flag, Some(true));
    assert_eq!(outcome2.effective_enabled, Some(true));
    assert!(cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        !state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );

    // Launch #3 (routine startup): `attempt_initial_enable` is now `false` so manual disable in
    // System Settings is respected.
    let mut launch3_initial_flag = None;
    let _ = sync_launch_at_login_on_startup_with_state_using(
        &cfg_mgr,
        &state_mgr,
        false,
        |_, attempt_initial| {
            launch3_initial_flag = Some(attempt_initial);
            LaunchAtLoginSyncOutcome::applied(false)
        },
    );
    assert_eq!(launch3_initial_flag, Some(false));
    assert!(!cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        !state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );
}

#[test]
fn reconcile_launch_at_login_from_os_updates_config_on_drift_only() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_mgr = ConfigManager::for_user_dir(dir.path(), AppConfig::default());
    assert!(cfg_mgr.current().general.enable_auto_start_up);

    // OS query unavailable -> no config mutation.
    assert_eq!(
        reconcile_launch_at_login_from_os_with(&cfg_mgr, || None),
        None
    );
    assert!(cfg_mgr.current().general.enable_auto_start_up);

    // User disabled login item in System Settings -> config reconciles to `false`.
    assert_eq!(
        reconcile_launch_at_login_from_os_with(&cfg_mgr, || Some(false)),
        Some(false)
    );
    assert!(!cfg_mgr.current().general.enable_auto_start_up);

    // User later approved/enabled login item in System Settings -> config reconciles to `true`.
    assert_eq!(
        reconcile_launch_at_login_from_os_with(&cfg_mgr, || Some(true)),
        Some(true)
    );
    assert!(cfg_mgr.current().general.enable_auto_start_up);
}

#[test]
fn reconcile_launch_at_login_with_state_preserves_pending_first_launch_retry() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_mgr = ConfigManager::for_user_dir(dir.path(), AppConfig::default());
    let state_mgr =
        crate::state::StateManager::for_user_dir(dir.path(), crate::state::AppState::default());

    // Simulate failed brand-new first launch (e.g. from DMG / App Translocation).
    let outcome = sync_launch_at_login_on_startup_with_state_using(
        &cfg_mgr,
        &state_mgr,
        true,
        |enabled, attempt_initial| {
            assert!(attempt_initial);
            LaunchAtLoginSyncOutcome::failed(enabled, None, "translocated app bundle")
        },
    );
    assert_eq!(outcome.effective_enabled, None);
    assert!(cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );

    // Opening Settings / refocusing the app before moving to `/Applications` triggers a read-only
    // OS refresh returning `false` (`NotRegistered`): must preserve both `enable_auto_start_up`
    // and `pending_login_item_registration` so the next launch still retries registration.
    assert_eq!(
        reconcile_launch_at_login_from_os_with_state_using(&cfg_mgr, &state_mgr, || Some(false)),
        Some(false)
    );
    assert!(cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );

    // If the user manually enables CrossPaste in System Settings (`Some(true)`), clear the
    // pending retry flag while keeping `enable_auto_start_up = true`.
    assert_eq!(
        reconcile_launch_at_login_from_os_with_state_using(&cfg_mgr, &state_mgr, || Some(true)),
        Some(true)
    );
    assert!(cfg_mgr.current().general.enable_auto_start_up);
    assert!(
        !state_mgr
            .current()
            .platform
            .macos
            .pending_login_item_registration
    );

    // Once no retry is pending, a subsequent System Settings disable (`Some(false)`) reconciles
    // `enable_auto_start_up` back to `false` as usual.
    assert_eq!(
        reconcile_launch_at_login_from_os_with_state_using(&cfg_mgr, &state_mgr, || Some(false)),
        Some(false)
    );
    assert!(!cfg_mgr.current().general.enable_auto_start_up);
}
