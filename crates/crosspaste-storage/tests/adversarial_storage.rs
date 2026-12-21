//! Adversarial input mutation matrix for `crosspaste-storage`:
//! - `PasteTaskExtraInfo` JSON decoding (explicit null, missing fields, unknown tags, extreme ints)
//! - Storage path safety, traversal defense, OS component sanitization, and collision truncation.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crosspaste_core::paste::{
    PasteCollection, PasteCoordinate, PasteData, PasteItem, create, paste_state,
};
use crosspaste_storage::paste::SourceIcon;
use crosspaste_storage::paste::files::{
    clear_paste_data, external_folder_name, get_file_paths, is_valid_transfer_component,
    resolve_non_conflict_component, safe_storage_component, sanitize_local_component,
    url_rendering_file_path, validate_import_paths,
};
use crosspaste_storage::path::{
    AppFileType, UserDataPathProvider, is_inside, strip_windows_verbatim_if_standard_str,
};
use crosspaste_storage::task::{
    BaseExtraInfo, DelayedDeleteExtraInfo, PasteTaskExtraInfo, PullExtraInfo, SyncExtraInfo,
};
use serde_json::json;

#[test]
fn task_extra_info_adversarial_mutation_matrix() {
    // 1. Reject malformed JSON, missing/unknown/null type discriminators, and missing/null
    //    required fields.
    for bad in [
        "",
        "   ",
        "null",
        "[]",
        "{}",
        r#"{"type":null}"#,
        r#"{"type":""}"#,
        r#"{"type":"htmlToImage"}"#,
        r#"{"type":"unknownFutureTask","executionHistories":[]}"#,
        r#"{"executionHistories":[]}"#,
        r#"{"type":"sync"}"#,
        r#"{"type":"sync","appInstanceId":null}"#,
        r#"{"type":"pull"}"#,
        r#"{"type":"pull","id":null}"#,
        r#"{"type":"pull","id":"not-int"}"#,
        r#"{"type":"switchLanguage"}"#,
        r#"{"type":"switchLanguage","language":null}"#,
        r#"{"type":"delayedDelete"}"#,
        r#"{"type":"delayedDelete","executeAfter":null}"#,
        r#"{"type":"base","executionHistories":null}"#,
    ] {
        assert!(
            PasteTaskExtraInfo::from_json(bad).is_err(),
            "PasteTaskExtraInfo should reject {bad}"
        );
    }

    // 2. Accept omitted default fields, explicit null on Option fields, unknown extra keys,
    //    extreme integer bounds, and non-BMP / RTL strings; verify idempotent round-trip.
    let valid_cases = [
        r#"{"type":"base","unknownField":123}"#.to_owned(),
        json!({
            "type": "sync",
            "appInstanceId": "app-😀-\u{202E}rtl",
            "targetAppInstanceIds": null,
            "executionHistories": [{
                "startTime": i64::MIN,
                "endTime": i64::MAX,
                "status": i32::MIN,
                "message": null
            }],
            "futureKey": true
        })
        .to_string(),
        json!({
            "type": "pull",
            "id": i64::MAX,
            "pullChunks": [i32::MIN, 0, i32::MAX]
        })
        .to_string(),
        json!({
            "type": "switchLanguage",
            "language": "zh_hant_😀"
        })
        .to_string(),
        json!({
            "type": "delayedDelete",
            "executeAfter": i64::MIN
        })
        .to_string(),
    ];

    for raw in valid_cases {
        let decoded = PasteTaskExtraInfo::from_json(&raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        let encoded = decoded.to_json();
        assert_eq!(PasteTaskExtraInfo::from_json(&encoded).unwrap(), decoded);
        match &decoded {
            PasteTaskExtraInfo::Base(BaseExtraInfo {
                execution_histories,
            }) => {
                assert!(execution_histories.is_empty());
            }
            PasteTaskExtraInfo::Sync(SyncExtraInfo {
                target_app_instance_ids,
                execution_histories,
                ..
            }) => {
                assert_eq!(*target_app_instance_ids, None);
                assert_eq!(execution_histories[0].message, None);
            }
            PasteTaskExtraInfo::Pull(PullExtraInfo {
                write_pasteboard,
                history_pull,
                ..
            }) => {
                // Omitted `writePasteboard` defaults to true for backward compatibility.
                assert!(*write_pasteboard);
                assert!(!*history_pull);
            }
            PasteTaskExtraInfo::DelayedDelete(DelayedDeleteExtraInfo { execute_after, .. }) => {
                assert_eq!(*execute_after, i64::MIN);
            }
            PasteTaskExtraInfo::SwitchLanguage(_) => {}
        }
    }
}

#[test]
fn storage_paths_and_file_sanitization_adversarial_matrix() {
    let workspace = tempfile::tempdir().unwrap();
    let managed_root = workspace.path().join("managed");
    let outside_dir = workspace.path().join("outside");
    fs::create_dir_all(&managed_root).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    let sentinel = outside_dir.join("do-not-delete.txt");
    fs::write(&sentinel, b"precious").unwrap();

    let provider = UserDataPathProvider::new(managed_root.clone());

    // 1. Transfer/storage component sanitization invariants on adversarial filenames.
    let long_cjk = format!("{}.txt", "测".repeat(120));
    let long_emoji_ext = format!("{}.{}", "🚀".repeat(80), "e".repeat(260));
    let adversarial_names: &[&str] = &[
        "",
        " ",
        "   ",
        ".",
        "..",
        "...",
        "a/b",
        r"a\b",
        "a\0b",
        "a\x01\x1F\x7Fb",
        "CON",
        "PRN.txt",
        "CONIN$",
        "COM¹.log",
        "LPT³",
        "C:evil.txt",
        "file:stream",
        "bad*?\"<>|.png",
        "😀👨‍👩‍👧‍👦\u{202E}rtl.png",
        "e\u{0301}中\u{0301}.pdf",
        &long_cjk,
        &long_emoji_ext,
    ];

    for &name in adversarial_names {
        let sanitized = sanitize_local_component(name);
        assert!(
            safe_storage_component(&sanitized),
            "sanitize_local_component({name:?}) = {sanitized:?} failed safe_storage_component"
        );
        assert!(
            is_valid_transfer_component(&sanitized),
            "sanitize_local_component({name:?}) = {sanitized:?} failed is_valid_transfer_component"
        );
        if cfg!(windows) {
            assert!(
                sanitized.encode_utf16().count() <= 255,
                "overflowed 255 UTF-16 units: {sanitized:?}"
            );
        } else {
            assert!(
                sanitized.len() <= 255,
                "overflowed 255 UTF-8 bytes: {sanitized:?}"
            );
        }
    }

    // 2. Collision resolution stays within OS component limits and produces unique names.
    let mut taken = HashSet::new();
    let base_long = sanitize_local_component(&long_cjk);
    for _ in 0..5 {
        let resolved = resolve_non_conflict_component(&base_long, &mut taken, true);
        if cfg!(windows) {
            assert!(
                resolved.encode_utf16().count() <= 255,
                "overflowed 255 UTF-16 units: {resolved:?}"
            );
        } else {
            assert!(resolved.len() <= 255, "overflowed 255 bytes: {resolved:?}");
        }
        assert!(safe_storage_component(&resolved));
    }
    assert_eq!(taken.len(), 5);

    // 3. Path traversal / absolute / drive / NUL entries never escape managed root or basePath.
    let malicious_paths = vec![
        "".to_owned(),
        ".".to_owned(),
        "..".to_owned(),
        "../outside/do-not-delete.txt".to_owned(),
        r"..\..\outside\do-not-delete.txt".to_owned(),
        "/etc/passwd".to_owned(),
        sentinel.to_string_lossy().into_owned(),
        r"C:\Windows\System32\cmd.exe".to_owned(),
        "peer/2026-12-21/1/a\0b.txt".to_owned(),
    ];
    let malicious_managed_item = PasteItem::Files(create::files(
        Vec::new(),
        Some("   ".into()), // blank basePath must normalize to managed storage
        malicious_paths.clone(),
        Default::default(),
        None,
    ));
    assert!(
        get_file_paths(&malicious_managed_item, &provider).is_empty(),
        "managed get_file_paths must drop all unsafe/traversal paths"
    );
    assert_eq!(
        external_folder_name(&malicious_managed_item, &provider),
        None
    );

    // Explicit external basePath: absolute/traversal/NUL entries still rejected.
    let external_item = PasteItem::Files(create::files(
        Vec::new(),
        Some(outside_dir.to_string_lossy().into_owned()),
        vec![
            "../managed/x".into(),
            "/etc/passwd".into(),
            "a\0b".into(),
            "do-not-delete.txt".into(),
        ],
        Default::default(),
        None,
    ));
    let resolved_ext = get_file_paths(&external_item, &provider);
    assert_eq!(resolved_ext, vec![sentinel.clone()]);
    assert_eq!(
        external_folder_name(&external_item, &provider).as_deref(),
        Some("outside")
    );

    // 4. `clear_paste_data` with crafted traversal paths and malicious URL hash never deletes
    //    anything outside the managed root.
    let malicious_paste = PasteData {
        id: 1,
        app_instance_id: "../outside".into(),
        paste_type: 3,
        paste_appear_item: Some(malicious_managed_item),
        paste_collection: PasteCollection::default(),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    clear_paste_data(&malicious_paste, &provider);
    assert!(sentinel.is_file(), "clear_paste_data escaped managed root");

    // 5. `validate_import_paths` rejects unsafe appInstanceId, tree keys, and basenames.
    assert!(validate_import_paths(&malicious_paste).is_err());
    let bad_tree_item = PasteItem::from_stored_json(
        &json!({
            "type": 3,
            "identifiers": "",
            "count": 1,
            "hash": "h",
            "size": 1,
            "fileInfoTreeMap": {
                "../escape": {"type": "file", "size": 1, "hash": "h"}
            },
            "relativePathList": ["valid-peer/2026-12-21/2/ok.txt"]
        })
        .to_string(),
    )
    .expect("bad tree item decodes for import validation test");
    let bad_tree_paste = PasteData {
        id: 2,
        app_instance_id: "valid-peer".into(),
        paste_type: 3,
        paste_appear_item: Some(bad_tree_item),
        ..PasteData::default()
    };
    assert!(validate_import_paths(&bad_tree_paste).is_err());

    // 6. URL opengraph path resolution, SourceIcon, is_inside, and Windows verbatim stripping
    //    never panic or escape on malicious segments.
    let bad_url = PasteItem::Url(crosspaste_core::paste::UrlPasteItem {
        identifiers: Vec::new(),
        hash: "../../outside/do-not-delete".into(),
        size: 10,
        url: "https://example.com".into(),
        extra_info: None,
    });
    let coord = PasteCoordinate {
        id: 1,
        app_instance_id: "../outside".into(),
        create_time: 1_700_000_000_000,
    };
    assert_eq!(url_rendering_file_path(&bad_url, &coord, &provider), None);
    assert_eq!(
        SourceIcon::find_cached_path(&provider, "../outside", "do-not-delete"),
        None
    );
    assert!(!is_inside(Path::new(""), &managed_root));
    assert!(!is_inside(&sentinel, &managed_root));
    assert!(is_inside(
        &provider.resolve(AppFileType::File).join("a/b"),
        &managed_root
    ));

    // Windows verbatim prefix stripping preserves Volume GUIDs and over-248 paths, strips standard.
    assert_eq!(
        strip_windows_verbatim_if_standard_str(r"\\?\C:\Users\demo").as_ref(),
        r"C:\Users\demo"
    );
    assert_eq!(
        strip_windows_verbatim_if_standard_str(r"\\?\UNC\server\share\a").as_ref(),
        r"\\server\share\a"
    );
    assert_eq!(
        strip_windows_verbatim_if_standard_str(r"\\?\Volume{1234}\foo").as_ref(),
        r"\\?\Volume{1234}\foo"
    );
    let very_long_win = format!(r"\\?\C:\{}", "a".repeat(260));
    assert_eq!(
        strip_windows_verbatim_if_standard_str(&very_long_win).as_ref(),
        very_long_win
    );
}
