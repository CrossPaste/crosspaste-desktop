use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use crosspaste_crypto::SecureKeyPair;
use sha2::{Digest, Sha256};

use crate::account::{
    CloudAccountClient, CloudDeviceKey, CloudEntitlement, CloudPlan, CloudQuota, CloudSession,
    CloudSessionSnapshot, CloudSessionState, InMemoryCloudContentKeyStore, SignInProvider,
    StateCloudSessionStore,
};
use crate::app_info_factory::create_app_info;
use crate::cli::NativeMessagingCliTarget;
use crate::config::{AppConfig, ConfigManager};
use crate::state::StateManager;

use super::protocol::*;
use super::service::*;

#[test]
fn allowed_origins_include_official_ids_and_valid_dev_overrides() {
    let default_ids = resolve_allowed_extension_ids(None);
    assert_eq!(
        default_ids,
        vec![
            "aajpcfbdbnaidaaljamjpmmjcfebhmlh".to_owned(),
            "nhgceglolckclkadihbcjgnbdlfbkkal".to_owned(),
        ]
    );

    let dev_id_1 = "abcdefghijklmnopabcdefghijklmnop";
    let dev_id_2 = "PONMLKJIHGFEDCBAPONMLKJIHGFEDCBA";
    let env = format!(
        " {dev_id_1} , chrome-extension://{dev_id_2}/ , aajpcfbdbnaidaaljamjpmmjcfebhmlh , invalid-id , zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz , "
    );
    let ids = resolve_allowed_extension_ids(Some(&env));
    assert_eq!(
        ids,
        vec![
            "aajpcfbdbnaidaaljamjpmmjcfebhmlh".to_owned(),
            "nhgceglolckclkadihbcjgnbdlfbkkal".to_owned(),
            dev_id_1.to_owned(),
            dev_id_2.to_ascii_lowercase(),
        ]
    );
}

#[test]
fn parse_chrome_origin_accepts_only_canonical_origin_urls() {
    assert_eq!(
        parse_chrome_origin_extension_id("chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/")
            .as_deref(),
        Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh")
    );
    assert_eq!(
        parse_chrome_origin_extension_id("chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh"),
        None
    );
    assert_eq!(
        parse_chrome_origin_extension_id("https://example.com/"),
        None
    );
    assert_eq!(
        parse_chrome_origin_extension_id("chrome-extension://not-a-valid-id/"),
        None
    );
}

#[test]
fn manifest_json_escapes_windows_backslashes_and_preserves_non_ascii_paths() {
    let ids = resolve_allowed_extension_ids(None);
    let win_path = r"C:\Users\测试用户\AppData\Local\CrossPaste\bin\crosspaste-cli.exe";
    let json = build_manifest_json(&ids, win_path).unwrap();

    // Must keep JSON-escaped Windows backslashes verbatim rather than forward slashes.
    assert!(
        json.contains(
            r#"C:\\Users\\测试用户\\AppData\\Local\\CrossPaste\\bin\\crosspaste-cli.exe"#
        ),
        "unexpected manifest JSON: {json}"
    );
    let parsed: NativeMessagingManifest = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.name, HOST_NAME);
    assert_eq!(parsed.host_type, "stdio");
    assert_eq!(parsed.path, win_path);
    assert_eq!(
        parsed.allowed_origins,
        vec![
            "chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/",
            "chrome-extension://nhgceglolckclkadihbcjgnbdlfbkkal/",
        ]
    );
}

#[test]
fn account_fingerprint_uses_domain_prefix_and_redacts_sensitive_fields() {
    let account_id = "acc_secret_01HXYZ";
    let fp = compute_account_fingerprint(account_id).unwrap();
    assert_eq!(fp.len(), 16);
    assert!(
        fp.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );

    let mut hasher = Sha256::new();
    hasher.update(b"crosspaste-host-match:acc_secret_01HXYZ");
    let digest = hasher.finalize();
    let expected: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(fp, expected);
    assert_eq!(compute_account_fingerprint("   "), None);

    let session = CloudSessionSnapshot {
        state: CloudSessionState::SignedIn {
            account_id: account_id.to_owned(),
            device_id: "dev_sensitive_999".to_owned(),
            provider: SignInProvider::Email,
            email: Some("private-user@example.com".to_owned()),
        },
        entitlement: CloudEntitlement {
            plan: CloudPlan::CloudMonthly,
            entitlement_ends_at: None,
            entitlement_resolved: true,
            quota: CloudQuota::default(),
            used_bytes: 0,
        },
        removed_from_account: false,
    };

    let state = NativeHostState::from_runtime(4242, &session, true);
    let state_json = serde_json::to_string(&state).unwrap();
    let msg_json = serde_json::to_string(&state.to_status_message()).unwrap();

    for serialized in [&state_json, &msg_json] {
        assert!(
            !serialized.contains(account_id),
            "leaked accountId: {serialized}"
        );
        assert!(
            !serialized.contains("private-user@example.com"),
            "leaked email: {serialized}"
        );
        assert!(
            !serialized.contains("dev_sensitive_999"),
            "leaked deviceId: {serialized}"
        );
        assert!(
            serialized.contains(&fp),
            "missing fingerprint: {serialized}"
        );
    }

    // Verify exact allowed keys on NativeHostState.
    let val: serde_json::Value = serde_json::from_str(&state_json).unwrap();
    let keys: Vec<&str> = val
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        vec![
            "pid",
            "status",
            "cloudSignedIn",
            "cloudSyncEnabled",
            "accountFingerprint"
        ]
    );

    // Free plan or disabled cloud sync sets cloudSyncEnabled=false while keeping cloudSignedIn=true.
    assert!(!NativeHostState::from_runtime(4242, &session, false).cloud_sync_enabled);
    let free_session = CloudSessionSnapshot {
        entitlement: CloudEntitlement {
            plan: CloudPlan::None,
            entitlement_resolved: true,
            ..CloudEntitlement::default()
        },
        ..session
    };
    let free_state = NativeHostState::from_runtime(4242, &free_session, true);
    assert!(free_state.cloud_signed_in);
    assert!(!free_state.cloud_sync_enabled);
    assert_eq!(
        free_state.account_fingerprint.as_deref(),
        Some(expected.as_str())
    );

    // Signed out clears both booleans and fingerprint.
    let signed_out = CloudSessionSnapshot {
        state: CloudSessionState::SignedOut,
        entitlement: CloudEntitlement::default(),
        removed_from_account: false,
    };
    let out_state = NativeHostState::from_runtime(4242, &signed_out, true);
    assert!(!out_state.cloud_signed_in);
    assert!(!out_state.cloud_sync_enabled);
    assert_eq!(out_state.account_fingerprint, None);
}

#[test]
fn stdio_frame_codec_round_trips_and_rejects_malformed_or_oversized_frames() {
    let msg = NativeHostStatusMessage {
        status: HOST_STATUS_RUNNING.to_owned(),
        cloud_signed_in: true,
        cloud_sync_enabled: true,
        account_fingerprint: Some("0123456789abcdef".to_owned()),
    };

    let mut wire = Vec::new();
    write_native_message(&mut wire, &msg).unwrap();

    let declared_len = u32::from_le_bytes(wire[..4].try_into().unwrap()) as usize;
    assert_eq!(declared_len, wire.len() - 4);

    let mut cursor = Cursor::new(&wire);
    let raw = read_native_message(&mut cursor).unwrap().unwrap();
    let decoded: NativeHostStatusMessage = serde_json::from_slice(&raw).unwrap();
    assert_eq!(decoded, msg);
    // Clean EOF after last frame returns Ok(None).
    assert_eq!(read_native_message(&mut cursor).unwrap(), None);

    // Zero-length frame is rejected.
    let mut zero = Cursor::new(0u32.to_le_bytes());
    assert!(read_native_message(&mut zero).is_err());

    // Truncated header is rejected.
    let mut short_hdr = Cursor::new([0x01u8, 0x00]);
    assert!(read_native_message(&mut short_hdr).is_err());

    // Truncated body is rejected.
    let mut short_body = Cursor::new([10u8, 0, 0, 0, b'{', b'}']);
    assert!(read_native_message(&mut short_body).is_err());

    // Oversized inbound frame is rejected without allocating huge memory.
    let too_big = (MAX_INBOUND_FRAME_BYTES as u32 + 1).to_le_bytes();
    let mut oversized = Cursor::new(too_big);
    assert!(read_native_message(&mut oversized).is_err());
}

#[test]
fn register_macos_writes_only_existing_browser_parents_with_direct_cli_binary() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let user_dir = temp.path().join("user");
    let cli_bin = temp
        .path()
        .join("CrossPaste.app/Contents/Resources/bin/crosspaste-cli");
    fs::create_dir_all(cli_bin.parent().unwrap()).unwrap();
    fs::write(&cli_bin, b"cli").unwrap();

    // Only Chrome and Arc parent directories exist.
    let chrome_parent = home.join("Library/Application Support/Google/Chrome");
    let arc_parent = home.join("Library/Application Support/Arc/User Data");
    fs::create_dir_all(&chrome_parent).unwrap();
    fs::create_dir_all(&arc_parent).unwrap();

    let report = register_host_for_platform(
        NativeMessagingPlatform::Macos,
        &home,
        &user_dir,
        Some(NativeMessagingCliTarget::DirectBinary(cli_bin.clone())),
        Some("abcdefghijklmnopabcdefghijklmnop"),
        |_, _| panic!("macOS must not touch Windows registry"),
    )
    .unwrap();

    assert!(!report.used_fallback_script);
    assert_eq!(report.host_executable_path, cli_bin);
    assert_eq!(report.written_manifests.len(), 2);
    assert!(
        chrome_parent
            .join("NativeMessagingHosts")
            .join(MANIFEST_FILE_NAME)
            .is_file()
    );
    assert!(
        arc_parent
            .join("NativeMessagingHosts")
            .join(MANIFEST_FILE_NAME)
            .is_file()
    );
    assert!(!home.join("Library/Application Support/Chromium").exists());

    let parsed: NativeMessagingManifest = serde_json::from_str(
        &fs::read_to_string(
            chrome_parent
                .join("NativeMessagingHosts")
                .join(MANIFEST_FILE_NAME),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(parsed.path, cli_bin.to_string_lossy());
    assert!(
        parsed
            .allowed_origins
            .contains(&"chrome-extension://abcdefghijklmnopabcdefghijklmnop/".to_owned())
    );
}

#[test]
fn register_linux_writes_only_existing_browser_parents_and_wraps_appimage() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let user_dir = temp.path().join("user");
    let appimage = temp.path().join("CrossPaste 3.0's.AppImage");
    fs::write(&appimage, b"appimage").unwrap();

    let chrome_parent = home.join(".config/google-chrome");
    let brave_parent = home.join(".config/BraveSoftware/Brave-Browser");
    fs::create_dir_all(&chrome_parent).unwrap();
    fs::create_dir_all(&brave_parent).unwrap();

    let report = register_host_for_platform(
        NativeMessagingPlatform::Linux,
        &home,
        &user_dir,
        Some(NativeMessagingCliTarget::LinuxAppImage(appimage)),
        None,
        |_, _| panic!("Linux must not touch Windows registry"),
    )
    .unwrap();

    assert!(!report.used_fallback_script);
    assert_eq!(report.written_manifests.len(), 2);
    assert!(
        report
            .host_executable_path
            .ends_with("native-messaging-host.sh")
    );
    let wrapper = fs::read_to_string(&report.host_executable_path).unwrap();
    assert!(wrapper.contains("--cli native-messaging-host \"$@\""));
    assert!(wrapper.contains(r"3.0'\''s.AppImage"));
    assert!(!home.join(".config/chromium").exists());
}

#[test]
fn register_windows_writes_user_dir_manifest_and_all_four_hkcu_keys() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let user_dir = temp.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let fake_cli = PathBuf::from(r"\\?\C:\Program Files\CrossPaste\bin\crosspaste-cli.exe");
    let mut recorded_keys: BTreeMap<String, String> = BTreeMap::new();

    let report = register_host_for_platform(
        NativeMessagingPlatform::Windows,
        &home,
        &user_dir,
        Some(NativeMessagingCliTarget::DirectBinary(fake_cli)),
        None,
        |key, value| {
            recorded_keys.insert(key.to_owned(), value.to_owned());
            Ok(())
        },
    )
    .unwrap();

    assert!(!report.used_fallback_script);
    assert_eq!(
        report.host_executable_path,
        PathBuf::from(r"C:\Program Files\CrossPaste\bin\crosspaste-cli.exe")
    );
    assert_eq!(
        report.written_manifests,
        vec![user_dir.join(MANIFEST_FILE_NAME)]
    );
    assert_eq!(
        report.written_registry_keys.len(),
        WINDOWS_REGISTRY_KEYS.len()
    );

    let raw_manifest = fs::read_to_string(user_dir.join(MANIFEST_FILE_NAME)).unwrap();
    assert!(raw_manifest.contains(r#"C:\\Program Files\\CrossPaste\\bin\\crosspaste-cli.exe"#));

    for &expected_key in WINDOWS_REGISTRY_KEYS {
        let reg_val = recorded_keys
            .get(expected_key)
            .unwrap_or_else(|| panic!("missing registry key {expected_key}"));
        assert!(reg_val.ends_with(MANIFEST_FILE_NAME));
        assert!(!reg_val.starts_with(r"\\?\"));
    }
}

#[test]
fn missing_cli_binary_degrades_safely_to_fallback_bridge_script() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let user_dir = temp.path().join("user");
    fs::create_dir_all(home.join("Library/Application Support/Google/Chrome")).unwrap();

    let unix_report = register_host_for_platform(
        NativeMessagingPlatform::Macos,
        &home,
        &user_dir,
        None,
        None,
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(unix_report.used_fallback_script);
    assert!(
        unix_report
            .host_executable_path
            .ends_with("native-messaging-host.sh")
    );
    assert!(unix_report.host_executable_path.is_file());

    let win_report = register_host_for_platform(
        NativeMessagingPlatform::Windows,
        &home,
        &user_dir,
        None,
        None,
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(win_report.used_fallback_script);
    assert!(
        win_report
            .host_executable_path
            .ends_with("native-messaging-host.bat")
    );
    let bat = fs::read_to_string(&win_report.host_executable_path).unwrap();
    assert!(bat.contains("%~dp0crosspaste.pid"));
}

#[test]
fn evaluate_extension_conflict_matches_same_account_and_ignores_other_accounts_or_disabled() {
    let desktop = NativeHostState {
        pid: std::process::id(),
        status: HOST_STATUS_RUNNING.to_owned(),
        cloud_signed_in: true,
        cloud_sync_enabled: true,
        account_fingerprint: Some("0123456789abcdef".to_owned()),
    };

    // Minimal extension report without accountFingerprint still triggers same-machine warning.
    let minimal = ExtensionStatusReport {
        bridge_pid: std::process::id(),
        extension_id: Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh".to_owned()),
        cloud_sync_enabled: true,
        cloud_signed_in: None,
        account_fingerprint: None,
        reported_at_ms: 1_760_000_000_000,
    };
    let conflict = evaluate_extension_conflict(&desktop, &minimal).unwrap();
    assert_eq!(
        conflict.extension_id.as_deref(),
        Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh")
    );
    assert_eq!(
        conflict.account_fingerprint.as_deref(),
        Some("0123456789abcdef")
    );

    // Different account fingerprint -> no conflict.
    let other_account = ExtensionStatusReport {
        account_fingerprint: Some("fedcba9876543210".to_owned()),
        ..minimal.clone()
    };
    assert_eq!(evaluate_extension_conflict(&desktop, &other_account), None);

    // Extension paused cloud sync -> no conflict.
    let ext_paused = ExtensionStatusReport {
        cloud_sync_enabled: false,
        ..minimal.clone()
    };
    assert_eq!(evaluate_extension_conflict(&desktop, &ext_paused), None);

    // Desktop cloud sync disabled -> no conflict.
    let desktop_disabled = NativeHostState {
        cloud_sync_enabled: false,
        ..desktop
    };
    assert_eq!(
        evaluate_extension_conflict(&desktop_disabled, &minimal),
        None
    );
}

#[tokio::test]
async fn service_writes_restricted_state_reacts_to_config_and_cleans_up_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    let config_manager = Arc::new(ConfigManager::for_user_dir(
        dir.path(),
        AppConfig::default(),
    ));
    let state_manager = Arc::new(StateManager::for_user_dir(
        dir.path(),
        crate::state::AppState::default(),
    ));
    let cloud_client: Arc<dyn CloudAccountClient> = Arc::new(
        crate::account::HttpCloudAccountClient::new(config_manager.clone()),
    );
    let cloud_session = CloudSession::new(
        create_app_info("inst-native-test".into()),
        cloud_client,
        CloudDeviceKey::new(Arc::new(SecureKeyPair::generate())),
        Arc::new(StateCloudSessionStore::new(state_manager)),
        Arc::new(InMemoryCloudContentKeyStore::default()),
    );

    let service = NativeMessagingHostService::new(
        dir.path().to_path_buf(),
        None,
        cloud_session,
        config_manager,
    );

    service.start(false);
    let state_path = service.state_file_path();
    assert!(state_path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&state_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let state = read_native_host_state(&state_path).unwrap();
    assert_eq!(state.pid, std::process::id());
    assert_eq!(state.status, HOST_STATUS_RUNNING);
    assert!(!state.cloud_signed_in);
    assert!(!state.cloud_sync_enabled);
    assert_eq!(state.account_fingerprint, None);

    // Dead bridge PID in extension report is ignored; live bridge PID triggers conflict when
    // desktop cloud sync is active.
    let active_desktop = NativeHostState {
        cloud_signed_in: true,
        cloud_sync_enabled: true,
        account_fingerprint: Some("0123456789abcdef".to_owned()),
        ..state.clone()
    };
    let report = ExtensionStatusReport {
        bridge_pid: std::process::id(),
        extension_id: Some("aajpcfbdbnaidaaljamjpmmjcfebhmlh".to_owned()),
        cloud_sync_enabled: true,
        cloud_signed_in: Some(true),
        account_fingerprint: Some("0123456789abcdef".to_owned()),
        reported_at_ms: 1_760_000_000_000,
    };
    write_restricted_json_atomic(&dir.path().join(EXTENSION_STATUS_FILE_NAME), &report).unwrap();
    service.refresh_extension_conflict(&active_desktop);
    assert!(service.current_extension_conflict().is_some());

    // Dead PID clears conflict.
    let dead_report = ExtensionStatusReport {
        bridge_pid: 0,
        ..report
    };
    write_restricted_json_atomic(&dir.path().join(EXTENSION_STATUS_FILE_NAME), &dead_report)
        .unwrap();
    service.refresh_extension_conflict(&active_desktop);
    assert!(service.current_extension_conflict().is_none());

    service.stop().await;
    assert!(!state_path.exists());
}
