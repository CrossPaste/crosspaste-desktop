use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::paste::{
    ExtraInfo, PasteCollection, PasteData, PasteItem, create, paste_state, properties,
};
use crosspaste_core::platform::Platform;
use crosspaste_platform::image::system_image_writer;
use crosspaste_storage::paste::files::url_rendering_target_path;
use crosspaste_storage::paste::{GUIDE_INDEX_KEY, SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::{ConnectInfo, SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};
use crosspaste_storage::{DB_NAME, Database};
use serde_json::{Map, Value, json};

use crate::bridge::{McpAppBridge, McpSyncFuture};
use crate::formatter::McpPasteItemFormatter;

use super::clipboard::{
    MCP_FILE_TREE_MAX_DEPTH, MCP_FILE_TREE_MAX_ENTRIES, MCP_FILE_TREE_MAX_SINGLE_FILE_BYTES,
    build_paste_data,
};
use super::*;

#[derive(Default)]
struct RecordingBridge {
    sync_calls: Mutex<Vec<(i64, bool, String)>>,
    sync_error: Mutex<Option<String>>,
    deleted_count: AtomicUsize,
    url_edited_ids: Mutex<Vec<i64>>,
    max_non_file_bytes: Mutex<Option<i64>>,
    protected_paths: Mutex<Vec<PathBuf>>,
}

impl RecordingBridge {
    fn sync_calls(&self) -> Vec<(i64, bool, String)> {
        self.sync_calls.lock().unwrap().clone()
    }

    fn set_sync_error(&self, err: Option<&str>) {
        *self.sync_error.lock().unwrap() = err.map(str::to_owned);
    }

    fn set_max_non_file_bytes(&self, limit: Option<i64>) {
        *self.max_non_file_bytes.lock().unwrap() = limit;
    }

    fn set_protected_paths(&self, paths: Vec<PathBuf>) {
        *self.protected_paths.lock().unwrap() = paths;
    }

    fn url_edited_ids(&self) -> Vec<i64> {
        self.url_edited_ids.lock().unwrap().clone()
    }
}

impl McpAppBridge for RecordingBridge {
    fn sync_paste_to_device<'a>(
        &'a self,
        paste_id: i64,
        is_file_type: bool,
        device_id: &'a str,
    ) -> McpSyncFuture<'a> {
        self.sync_calls
            .lock()
            .unwrap()
            .push((paste_id, is_file_type, device_id.to_owned()));
        let error = self.sync_error.lock().unwrap().clone();
        Box::pin(async move {
            match error {
                Some(msg) => Err(msg),
                None => Ok(()),
            }
        })
    }

    fn on_paste_deleted(&self) {
        self.deleted_count.fetch_add(1, Ordering::SeqCst);
    }

    fn on_url_paste_edited(&self, paste_id: i64) {
        self.url_edited_ids.lock().unwrap().push(paste_id);
    }

    fn max_non_file_paste_bytes(&self) -> Option<i64> {
        *self.max_non_file_bytes.lock().unwrap()
    }

    fn protected_paths(&self) -> Vec<PathBuf> {
        self.protected_paths.lock().unwrap().clone()
    }
}

struct ToolHarness {
    _dir: tempfile::TempDir,
    data_dir: PathBuf,
    db: Arc<Database>,
    path_provider: Arc<UserDataPathProvider>,
    paste_dao: Arc<SqlPasteDao>,
    tag_dao: Arc<SqlPasteTagDao>,
    sync_dao: Arc<SqlSyncRuntimeInfoDao>,
    bridge: Arc<RecordingBridge>,
    provider: McpToolProvider,
}

struct DeviceSpec<'a> {
    id: &'a str,
    name: &'a str,
    note_name: Option<&'a str>,
    platform_name: &'a str,
    state: i32,
    allow_send: bool,
    allow_receive: bool,
}

impl ToolHarness {
    fn new() -> Self {
        Self::build(true)
    }

    fn without_bridge() -> Self {
        Self::build(false)
    }

    fn build(attach_bridge: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
        let app_info = AppInfo {
            app_instance_id: "local-inst".into(),
            app_version: "3.0.0".into(),
            app_revision: "test".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let path_provider = Arc::new(UserDataPathProvider::new(data_dir.clone()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            path_provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
        let sync_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db.clone()));
        let formatter = Arc::new(McpPasteItemFormatter::new(
            paste_dao.clone(),
            path_provider.clone(),
            system_image_writer(),
        ));
        let bridge = Arc::new(RecordingBridge::default());
        let app_bridge: Option<Arc<dyn McpAppBridge>> = if attach_bridge {
            Some(bridge.clone())
        } else {
            None
        };
        let provider = McpToolProvider::new(
            app_info,
            paste_dao.clone(),
            tag_dao.clone(),
            sync_dao.clone(),
            path_provider.clone(),
            formatter,
            app_bridge,
        );
        Self {
            _dir: dir,
            data_dir,
            db,
            path_provider,
            paste_dao,
            tag_dao,
            sync_dao,
            bridge,
            provider,
        }
    }

    async fn call(&self, name: &str, args: Value) -> CallToolResult {
        let map: Map<String, Value> = match args {
            Value::Object(m) => m,
            _ => panic!("expected JSON object for tool arguments"),
        };
        self.provider.call_tool(name, Some(&map)).await.unwrap()
    }

    fn insert_item(&self, item: PasteItem, remote: bool, state: i32) -> i64 {
        let paste = PasteData {
            app_instance_id: if remote {
                "remote-peer".into()
            } else {
                "local-inst".into()
            },
            paste_type: item.paste_type().code,
            size: item.size(),
            hash: item.hash().to_owned(),
            paste_appear_item: Some(item),
            paste_collection: PasteCollection::default(),
            source: Some(if remote { "RemoteApp" } else { "Notes" }.into()),
            create_time: 1_700_000_000_000,
            paste_state: state,
            remote,
            ..PasteData::default()
        };
        self.paste_dao
            .create_paste_data(&paste, Some(state))
            .unwrap()
    }

    fn add_device(&self, spec: DeviceSpec<'_>) {
        let sync_info = SyncInfo {
            app_info: AppInfo {
                app_instance_id: spec.id.into(),
                app_version: "3.0.0".into(),
                app_revision: "1".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("hw-uuid-{}", spec.id),
                device_name: spec.name.into(),
                platform: Platform {
                    name: spec.platform_name.into(),
                    arch: "arm64".into(),
                    bit_mode: 64,
                    version: "15.0".into(),
                },
                host_info_list: vec![HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.77.42".into(),
                    last_seen: 100,
                }],
                port: 13129,
            },
        };
        let connect = if spec.state == sync_state::CONNECTED {
            Some(ConnectInfo {
                network_prefix_length: 24,
                host_address: "192.168.77.42".into(),
            })
        } else {
            None
        };
        self.sync_dao
            .insert_or_update_sync_info(&sync_info, connect.as_ref())
            .unwrap();
        let mut stored = self
            .sync_dao
            .get_sync_runtime_info(spec.id)
            .unwrap()
            .unwrap();
        stored.connect_state = spec.state;
        self.sync_dao.update_connect_info(&stored).unwrap();
        stored.allow_send = spec.allow_send;
        self.sync_dao.update_allow_send(&stored).unwrap();
        stored.allow_receive = spec.allow_receive;
        self.sync_dao.update_allow_receive(&stored).unwrap();
        if let Some(note) = spec.note_name {
            stored.note_name = Some(note.into());
            self.sync_dao.update_note_name(&stored).unwrap();
        }
        let _: SyncRuntimeInfo = self
            .sync_dao
            .get_sync_runtime_info(spec.id)
            .unwrap()
            .unwrap();
    }
}

fn first_text(res: &CallToolResult) -> &str {
    match res.content.first().expect("at least one content block") {
        crate::protocol::ContentBlock::Text { text } => text,
        other => panic!("expected text content block, got {other:?}"),
    }
}

#[test]
fn build_paste_data_rejects_empty_files_empty_dirs_and_control_only_urls() {
    let dir = tempfile::tempdir().unwrap();
    let empty_dir = dir.path().join("empty_dir");
    std::fs::create_dir(&empty_dir).unwrap();
    let empty_file = dir.path().join("empty.txt");
    std::fs::write(&empty_file, b"").unwrap();
    let empty_png = dir.path().join("empty.png");
    std::fs::write(&empty_png, b"").unwrap();

    assert!(
        build_paste_data("inst", empty_dir.to_str().unwrap(), "file", &[]).is_err(),
        "empty directory must be rejected"
    );
    assert!(
        build_paste_data("inst", empty_file.to_str().unwrap(), "file", &[]).is_err(),
        "0-byte file must be rejected"
    );
    assert!(
        build_paste_data("inst", empty_png.to_str().unwrap(), "image", &[]).is_err(),
        "0-byte image must be rejected"
    );
    #[cfg(unix)]
    {
        let empty_file_link = dir.path().join("alias.txt");
        std::os::unix::fs::symlink(&empty_file, &empty_file_link).unwrap();
        assert!(
            build_paste_data("inst", empty_file_link.to_str().unwrap(), "file", &[]).is_err(),
            "symlink to 0-byte file must be rejected"
        );
        let empty_png_link = dir.path().join("alias.png");
        std::os::unix::fs::symlink(&empty_png, &empty_png_link).unwrap();
        assert!(
            build_paste_data("inst", empty_png_link.to_str().unwrap(), "image", &[]).is_err(),
            "symlink to 0-byte image must be rejected"
        );
    }
    assert!(
        !"\u{001C}\u{001F}".trim().is_empty(),
        "Rust str::trim leaves ASCII separators intact"
    );
    assert!(
        build_paste_data("inst", "\u{001C}\u{001F}", "url", &[]).is_err(),
        "ASCII-separator-only URL trimming to empty via kotlin_trim must be rejected"
    );
    assert!(
        build_paste_data("inst", "relative/file.txt", "file", &[]).is_err(),
        "relative file path must be rejected"
    );
    assert!(
        build_paste_data("inst", "/definitely/missing/file.png", "image", &[]).is_err(),
        "missing image path must be rejected"
    );
    assert!(
        build_paste_data("inst", "/tmp/not-image.txt", "image", &[]).is_err(),
        "unsupported image extension must be rejected"
    );
    let img_dir = dir.path().join("folder.png");
    std::fs::create_dir(&img_dir).unwrap();
    assert!(
        build_paste_data("inst", img_dir.to_str().unwrap(), "image", &[]).is_err(),
        "directory named *.png must be rejected as image"
    );
    assert!(build_paste_data("inst", "<div>   </div>", "html", &[]).is_err());
    assert!(build_paste_data("inst", "not rtf", "rtf", &[]).is_err());
    assert!(build_paste_data("inst", "not-a-color", "color", &[]).is_err());
}

#[test]
fn list_tools_declares_all_eleven_tools_with_valid_annotations() {
    let h = ToolHarness::new();
    let tools = h.provider.list_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "search_clipboard",
            "get_paste_item",
            "get_clipboard_stats",
            "list_tags",
            "add_to_clipboard",
            "edit_paste_item",
            "delete_paste_item",
            "add_tag_to_paste",
            "remove_tag_from_paste",
            "list_devices",
            "sync_paste_to_device",
        ]
    );
    for tool in &tools {
        assert!(!tool.description.is_empty(), "{}", tool.name);
        assert_eq!(tool.input_schema["type"], "object", "{}", tool.name);
        assert!(tool.annotations.is_some(), "{}", tool.name);
    }
    let delete_ann = tools
        .iter()
        .find(|t| t.name == "delete_paste_item")
        .unwrap()
        .annotations
        .as_ref()
        .unwrap();
    assert_eq!(delete_ann.destructive_hint, Some(true));
    assert_eq!(delete_ann.read_only_hint, Some(false));

    let sync_ann = tools
        .iter()
        .find(|t| t.name == "sync_paste_to_device")
        .unwrap()
        .annotations
        .as_ref()
        .unwrap();
    assert_eq!(sync_ann.open_world_hint, Some(true));
    assert_eq!(sync_ann.read_only_hint, Some(false));
}

#[tokio::test]
async fn edit_paste_item_updates_text_html_rtf_color_url_and_title_with_cas() {
    let h = ToolHarness::new();

    // 1. Text edit with guideIndex stripping, unknown companion preservation, and FTS update.
    let mut guide_extra = ExtraInfo::new();
    guide_extra.insert(GUIDE_INDEX_KEY.to_owned(), json!(0));
    let text_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "alpha original".into(),
        Some(guide_extra),
    ));
    let text_id = h.insert_item(text_item, false, paste_state::LOADED);
    let unknown_companion = r#"{"type":999,"hash":"future","payload":"keep"}"#;
    let raw_collection =
        Value::Array(vec![Value::String(unknown_companion.to_owned())]).to_string();
    h.db.connection()
        .execute(
            "UPDATE PasteDataEntity SET pasteCollection = ?1 WHERE id = ?2",
            (&raw_collection, text_id),
        )
        .unwrap();

    let original_hash = h
        .paste_dao
        .get_loaded_paste_data(text_id)
        .unwrap()
        .unwrap()
        .hash;

    // Stale expected_hash must fail cleanly without mutating the row.
    let conflict = h
        .call(
            "edit_paste_item",
            json!({"id": text_id, "content": "should not save", "expected_hash": "wrong-hash"}),
        )
        .await;
    assert_eq!(conflict.is_error, Some(true));
    assert!(first_text(&conflict).contains("hash mismatch"));
    assert_eq!(
        h.paste_dao
            .get_loaded_paste_data(text_id)
            .unwrap()
            .unwrap()
            .hash,
        original_hash
    );

    // Matching expected_hash succeeds and updates content, title, and FTS index.
    let ok = h
        .call(
            "edit_paste_item",
            json!({
                "id": text_id,
                "content": "omega revised",
                "title": "Renamed Note",
                "expected_hash": original_hash
            }),
        )
        .await;
    assert!(ok.is_error.is_none(), "{}", first_text(&ok));
    let updated_snap = h
        .paste_dao
        .get_no_delete_paste_snapshot(text_id)
        .unwrap()
        .unwrap();
    assert_eq!(updated_snap.raw_collection, raw_collection);
    let appear = updated_snap.paste.paste_appear_item.as_ref().unwrap();
    assert!(
        appear
            .extra_info()
            .and_then(|m| m.get(GUIDE_INDEX_KEY))
            .is_none(),
        "guideIndex must be stripped after edit"
    );
    assert_eq!(appear.user_edit_name().as_deref(), Some("Renamed Note"));

    let search_new = h.call("search_clipboard", json!({"query": "omega"})).await;
    assert!(first_text(&search_new).contains(&format!("ID: {text_id}")));
    let search_old = h.call("search_clipboard", json!({"query": "alpha"})).await;
    assert_eq!(first_text(&search_old), "No clipboard items found.");

    // get_paste_item exposes Hash and Title.
    let fetched = h.call("get_paste_item", json!({"id": text_id})).await;
    let fetched_text = first_text(&fetched);
    assert!(fetched_text.contains(&format!("Hash: {}", updated_snap.paste.hash)));
    assert!(fetched_text.contains("Title: Renamed Note"));
    assert!(fetched_text.contains("omega revised"));

    // 2. HTML, RTF, and Color edits.
    let html_id = h.insert_item(
        PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>before</p>".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let html_res = h
        .call(
            "edit_paste_item",
            json!({"id": html_id, "content": "<p>after html</p>"}),
        )
        .await;
    assert!(html_res.is_error.is_none(), "{}", first_text(&html_res));

    let rtf_id = h.insert_item(
        PasteItem::Rtf(create::rtf(
            vec!["text/rtf".into()],
            r"{\rtf1 before}".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let rtf_res = h
        .call(
            "edit_paste_item",
            json!({"id": rtf_id, "content": r"{\rtf1 after}"}),
        )
        .await;
    assert!(rtf_res.is_error.is_none(), "{}", first_text(&rtf_res));

    let color_id = h.insert_item(
        PasteItem::Color(create::color(Vec::new(), 0xFFFF_0000_u32 as i32, None)),
        false,
        paste_state::LOADED,
    );
    let color_res = h
        .call(
            "edit_paste_item",
            json!({"id": color_id, "content": "rgb(0, 128, 255)"}),
        )
        .await;
    assert!(color_res.is_error.is_none(), "{}", first_text(&color_res));
    let color_fetched = h.call("get_paste_item", json!({"id": color_id})).await;
    assert!(first_text(&color_fetched).contains("Hex: #0080FFFF"));

    // 3. URL edit clears stale title, deletes cached rendering file, and schedules OpenGraph.
    let mut url_extra = ExtraInfo::new();
    url_extra.insert(properties::TITLE.to_owned(), json!("Old Page Title"));
    let url_item = PasteItem::Url(create::url(
        vec!["application/x-java-url".into()],
        "https://old.example.com",
        Some(url_extra),
    ));
    let url_id = h.insert_item(url_item.clone(), false, paste_state::LOADED);
    let stored_url = h.paste_dao.get_loaded_paste_data(url_id).unwrap().unwrap();
    let render_path = url_rendering_target_path(
        stored_url.paste_appear_item.as_ref().unwrap(),
        &stored_url.paste_coordinate(),
        &h.path_provider,
    )
    .unwrap();
    std::fs::create_dir_all(render_path.parent().unwrap()).unwrap();
    std::fs::write(&render_path, b"cached-preview").unwrap();
    assert!(render_path.exists());

    // Editing to the exact same URL keeps title and does not invoke OpenGraph refresh.
    let same_url = h
        .call(
            "edit_paste_item",
            json!({"id": url_id, "content": "https://old.example.com"}),
        )
        .await;
    assert!(same_url.is_error.is_none(), "{}", first_text(&same_url));
    assert!(h.bridge.url_edited_ids().is_empty());
    assert!(render_path.exists());

    // Editing to a different URL clears title & rendering cache and notifies bridge.
    let changed_url = h
        .call(
            "edit_paste_item",
            json!({"id": url_id, "content": "https://new.example.com/path"}),
        )
        .await;
    assert!(
        changed_url.is_error.is_none(),
        "{}",
        first_text(&changed_url)
    );
    assert!(
        !render_path.exists(),
        "stale OpenGraph cache must be removed"
    );
    assert_eq!(h.bridge.url_edited_ids(), vec![url_id]);
    let updated_url = h.paste_dao.get_loaded_paste_data(url_id).unwrap().unwrap();
    match updated_url.paste_appear_item.as_ref().unwrap() {
        PasteItem::Url(u) => {
            assert_eq!(u.url, "https://new.example.com/path");
            assert!(u.title().is_none(), "stale page title must be cleared");
        }
        other => panic!("expected URL item, got {other:?}"),
    }

    // 4. Title-only edit works on a file paste (whereas content edit is rejected).
    let external_dir = tempfile::tempdir().unwrap();
    let file_path = external_dir.path().join("doc.txt");
    std::fs::write(&file_path, b"hello file").unwrap();
    let add_file = h
        .call(
            "add_to_clipboard",
            json!({"content": file_path.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert!(add_file.is_error.is_none());
    let file_id = h
        .paste_dao
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;

    let edit_file_content = h
        .call(
            "edit_paste_item",
            json!({"id": file_id, "content": "overwrite file"}),
        )
        .await;
    assert_eq!(edit_file_content.is_error, Some(true));
    assert!(first_text(&edit_file_content).contains("cannot have its content edited"));

    let edit_file_title = h
        .call(
            "edit_paste_item",
            json!({"id": file_id, "title": "Quarterly Report"}),
        )
        .await;
    assert!(
        edit_file_title.is_error.is_none(),
        "{}",
        first_text(&edit_file_title)
    );
    let file_detail = h.call("get_paste_item", json!({"id": file_id})).await;
    assert!(first_text(&file_detail).contains("Title: Quarterly Report"));
}

#[tokio::test]
async fn edit_paste_item_enforces_validation_and_security_boundaries() {
    let h = ToolHarness::new();
    let text_id = h.insert_item(
        PasteItem::Text(create::text(vec!["text/plain".into()], "keep".into(), None)),
        false,
        paste_state::LOADED,
    );
    let url_id = h.insert_item(
        PasteItem::Url(create::url(
            vec!["application/x-java-url".into()],
            "https://example.com",
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let html_id = h.insert_item(
        PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>ok</p>".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let rtf_id = h.insert_item(
        PasteItem::Rtf(create::rtf(
            vec!["text/rtf".into()],
            r"{\rtf1 ok}".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let color_id = h.insert_item(
        PasteItem::Color(create::color(Vec::new(), 0xFFFF_0000_u32 as i32, None)),
        false,
        paste_state::LOADED,
    );
    let loading_id = h.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "loading".into(),
            None,
        )),
        false,
        paste_state::LOADING,
    );

    // Explicit positive id required; never defaults to latest.
    for bad_args in [
        json!({"content": "no id"}),
        json!({"id": 0, "content": "zero"}),
        json!({"id": -1, "content": "neg"}),
        json!({"id": 1.5, "content": "float"}),
        json!({"id": "abc", "content": "nan"}),
        json!({"id": text_id}),
        json!({"id": text_id, "content": "   "}),
        json!({"id": text_id, "title": "   "}),
        json!({"id": text_id, "content": 123}),
        json!({"id": text_id, "content": "ok", "expected_hash": "  "}),
        json!({"id": 999_999, "content": "missing"}),
    ] {
        let res = h.call("edit_paste_item", bad_args.clone()).await;
        assert_eq!(res.is_error, Some(true), "should reject {bad_args}");
    }

    // Loading row rejected with retryable message.
    let loading_res = h
        .call(
            "edit_paste_item",
            json!({"id": loading_id, "content": "updated"}),
        )
        .await;
    assert_eq!(loading_res.is_error, Some(true));
    assert!(first_text(&loading_res).contains("still being saved"));

    // Dangerous / malformed URL schemes rejected.
    for bad_url in [
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "https://example.com/has space",
        "not a url",
    ] {
        let res = h
            .call("edit_paste_item", json!({"id": url_id, "content": bad_url}))
            .await;
        assert_eq!(res.is_error, Some(true), "should reject url {bad_url}");
    }

    // Invalid HTML, RTF, and Color rejected.
    assert_eq!(
        h.call(
            "edit_paste_item",
            json!({"id": html_id, "content": "<div><span> </span></div>"})
        )
        .await
        .is_error,
        Some(true)
    );
    assert_eq!(
        h.call(
            "edit_paste_item",
            json!({"id": rtf_id, "content": "plain text"})
        )
        .await
        .is_error,
        Some(true)
    );
    assert_eq!(
        h.call(
            "edit_paste_item",
            json!({"id": color_id, "content": "#GGGGGG"})
        )
        .await
        .is_error,
        Some(true)
    );

    // Live non-file size limit enforced for both edit_paste_item and add_to_clipboard.
    h.bridge.set_max_non_file_bytes(Some(16));
    let oversized_edit = h
        .call(
            "edit_paste_item",
            json!({"id": text_id, "content": "0123456789abcdefX"}),
        )
        .await;
    assert_eq!(oversized_edit.is_error, Some(true));
    assert!(first_text(&oversized_edit).contains("exceeds"));

    let oversized_add = h
        .call(
            "add_to_clipboard",
            json!({"content": "0123456789abcdefX", "type": "text"}),
        )
        .await;
    assert_eq!(oversized_add.is_error, Some(true));
    assert!(first_text(&oversized_add).contains("exceeds"));
}

#[tokio::test]
async fn delete_paste_item_soft_deletes_and_enforces_boundaries() {
    let h = ToolHarness::new();
    let external_dir = tempfile::tempdir().unwrap();
    let external_file = external_dir.path().join("keep_me.txt");
    std::fs::write(&external_file, b"precious user file").unwrap();

    let add_res = h
        .call(
            "add_to_clipboard",
            json!({"content": external_file.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert!(add_res.is_error.is_none());
    let file_paste_id = h
        .paste_dao
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;

    // Missing or invalid IDs are rejected (never implicitly deletes latest).
    for bad in [
        json!({}),
        json!({"id": 0}),
        json!({"id": -3}),
        json!({"id": "not-a-number"}),
        json!({"id": 999_999}),
    ] {
        let res = h.call("delete_paste_item", bad.clone()).await;
        assert_eq!(res.is_error, Some(true), "should reject {bad}");
    }
    assert_eq!(h.bridge.deleted_count.load(Ordering::SeqCst), 0);

    // Valid delete marks row DELETED, notifies drain hook, and leaves external file untouched.
    let del = h
        .call("delete_paste_item", json!({"id": file_paste_id}))
        .await;
    assert!(del.is_error.is_none(), "{}", first_text(&del));
    assert_eq!(h.bridge.deleted_count.load(Ordering::SeqCst), 1);
    assert!(
        h.paste_dao
            .get_no_delete_paste_data(file_paste_id)
            .unwrap()
            .is_none()
    );
    assert!(
        h.paste_dao
            .get_delete_paste_data(file_paste_id)
            .unwrap()
            .is_some()
    );
    assert!(
        external_file.exists(),
        "soft delete must never delete external user files"
    );

    // Deleting the same ID a second time fails cleanly without firing drain hook again.
    let del_again = h
        .call("delete_paste_item", json!({"id": file_paste_id}))
        .await;
    assert_eq!(del_again.is_error, Some(true));
    assert_eq!(h.bridge.deleted_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn tag_bind_and_unbind_are_idempotent_atomic_and_reject_invalid_inputs() {
    let h = ToolHarness::new();
    let paste_id = h.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "tagged snippet".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let fav_id = h.tag_dao.create_paste_tag("Favorite", 0xFF0000).unwrap();
    let work_id = h.tag_dao.create_paste_tag("Work", 0x0000FF).unwrap();

    // Bind by tag name.
    let bind1 = h
        .call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag": "Favorite"}),
        )
        .await;
    assert!(bind1.is_error.is_none(), "{}", first_text(&bind1));
    assert!(first_text(&bind1).contains("Successfully added tag"));

    // Re-binding is idempotent (must NOT toggle off!).
    let bind_again = h
        .call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": fav_id}),
        )
        .await;
    assert!(bind_again.is_error.is_none());
    assert!(first_text(&bind_again).contains("already attached"));
    assert_eq!(h.tag_dao.get_paste_tags(paste_id).unwrap(), vec![fav_id]);

    // Bind second tag by both matching tag_id and tag name.
    let bind2 = h
        .call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": work_id, "tag": "Work"}),
        )
        .await;
    assert!(bind2.is_error.is_none());

    // Search by tag and get_paste_item reflect attached tags.
    let search = h.call("search_clipboard", json!({"tag": "Favorite"})).await;
    assert!(first_text(&search).contains(&format!("ID: {paste_id}")));
    let item_view = h.call("get_paste_item", json!({"id": paste_id})).await;
    assert!(first_text(&item_view).contains("Tags: [1] Favorite, [2] Work"));

    // Unbind by tag_id and verify idempotency.
    let unbind1 = h
        .call(
            "remove_tag_from_paste",
            json!({"paste_id": paste_id, "tag_id": fav_id}),
        )
        .await;
    assert!(unbind1.is_error.is_none());
    assert!(first_text(&unbind1).contains("Successfully removed tag"));

    let unbind_again = h
        .call(
            "remove_tag_from_paste",
            json!({"paste_id": paste_id, "tag": "Favorite"}),
        )
        .await;
    assert!(unbind_again.is_error.is_none());
    assert!(first_text(&unbind_again).contains("is not attached"));
    assert_eq!(h.tag_dao.get_paste_tags(paste_id).unwrap(), vec![work_id]);

    // Duplicate tag name ambiguity forces explicit tag_id.
    let dup_a = h.tag_dao.create_paste_tag("Dup", 0x111111).unwrap();
    let _dup_b = h.tag_dao.create_paste_tag("Dup", 0x222222).unwrap();
    let ambiguous = h
        .call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag": "Dup"}),
        )
        .await;
    assert_eq!(ambiguous.is_error, Some(true));
    assert!(first_text(&ambiguous).contains("multiple tags"));
    let disambiguated = h
        .call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": dup_a}),
        )
        .await;
    assert!(disambiguated.is_error.is_none());

    // Security/validation boundaries.
    for (tool, args) in [
        ("add_tag_to_paste", json!({"tag": "Favorite"})),
        (
            "add_tag_to_paste",
            json!({"paste_id": 0, "tag": "Favorite"}),
        ),
        ("add_tag_to_paste", json!({"paste_id": paste_id})),
        (
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag": "   "}),
        ),
        (
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": fav_id, "tag": "Work"}),
        ),
        (
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag": "DoesNotExist"}),
        ),
        (
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": 999_999}),
        ),
        (
            "add_tag_to_paste",
            json!({"paste_id": 999_999, "tag_id": fav_id}),
        ),
        (
            "remove_tag_from_paste",
            json!({"paste_id": 999_999, "tag_id": fav_id}),
        ),
    ] {
        let res = h.call(tool, args.clone()).await;
        assert_eq!(res.is_error, Some(true), "{tool} should reject {args}");
    }

    // Deleted paste cannot be tagged or untagged (prevents orphan rows with FK off).
    h.paste_dao.mark_delete_paste_data(paste_id).unwrap();
    assert_eq!(
        h.call(
            "add_tag_to_paste",
            json!({"paste_id": paste_id, "tag_id": fav_id})
        )
        .await
        .is_error,
        Some(true)
    );
    assert_eq!(
        h.call(
            "remove_tag_from_paste",
            json!({"paste_id": paste_id, "tag_id": work_id})
        )
        .await
        .is_error,
        Some(true)
    );
}

#[tokio::test]
async fn list_devices_formats_filters_and_redacts_network_internals() {
    let h = ToolHarness::new();

    assert_eq!(
        first_text(&h.call("list_devices", json!({})).await),
        "No devices found."
    );
    assert_eq!(
        first_text(
            &h.call("list_devices", json!({"connected_only": true}))
                .await
        ),
        "No connected devices found."
    );

    h.add_device(DeviceSpec {
        id: "peer-mac",
        name: "Raw MacBook",
        note_name: Some("Studio Mac"),
        platform_name: Platform::MACOS,
        state: sync_state::CONNECTED,
        allow_send: true,
        allow_receive: true,
    });
    h.add_device(DeviceSpec {
        id: "peer-win",
        name: "Desk PC",
        note_name: None,
        platform_name: Platform::WINDOWS,
        state: sync_state::DISCONNECTED,
        allow_send: false,
        allow_receive: false,
    });

    let all = h.call("list_devices", json!({})).await;
    assert!(all.is_error.is_none());
    let all_text = first_text(&all);
    assert!(all_text.contains("Devices (2):"), "{all_text}");
    assert!(all_text.contains("ID: peer-mac"), "{all_text}");
    assert!(all_text.contains("Name: Studio Mac"), "{all_text}");
    assert!(all_text.contains("State: connected"), "{all_text}");
    assert!(all_text.contains("ID: peer-win"), "{all_text}");
    assert!(all_text.contains("Name: Desk PC"), "{all_text}");
    assert!(all_text.contains("State: disconnected"), "{all_text}");
    assert!(all_text.contains("Allow Send: false"), "{all_text}");
    assert!(all_text.contains("Allow Receive: false"), "{all_text}");
    assert!(all_text.contains("Platform: macOS"), "{all_text}");

    // Security boundary: do not expose raw LAN IP addresses, ports, or hardware device UUIDs.
    assert!(!all_text.contains("192.168.77.42"), "{all_text}");
    assert!(!all_text.contains("13129"), "{all_text}");
    assert!(!all_text.contains("hw-uuid-"), "{all_text}");

    let connected = h
        .call("list_devices", json!({"connected_only": true}))
        .await;
    let connected_text = first_text(&connected);
    assert!(connected_text.contains("Devices (1):"), "{connected_text}");
    assert!(connected_text.contains("ID: peer-mac"));
    assert!(!connected_text.contains("ID: peer-win"));

    // Invalid connected_only type rejected.
    let bad = h
        .call("list_devices", json!({"connected_only": "true"}))
        .await;
    assert_eq!(bad.is_error, Some(true));
}

#[tokio::test]
async fn sync_paste_to_device_routes_local_pastes_and_enforces_security_boundaries() {
    let h = ToolHarness::new();
    h.add_device(DeviceSpec {
        id: "peer-ok",
        name: "MacBook Pro",
        note_name: None,
        platform_name: Platform::MACOS,
        state: sync_state::CONNECTED,
        allow_send: true,
        allow_receive: true,
    });
    h.add_device(DeviceSpec {
        id: "peer-nosend",
        name: "Read Only",
        note_name: None,
        platform_name: Platform::LINUX,
        state: sync_state::CONNECTED,
        allow_send: false,
        allow_receive: true,
    });
    h.add_device(DeviceSpec {
        id: "peer-offline",
        name: "Sleeping Phone",
        note_name: None,
        platform_name: Platform::IPHONE,
        state: sync_state::DISCONNECTED,
        allow_send: true,
        allow_receive: true,
    });
    h.add_device(DeviceSpec {
        id: "peer-ext",
        name: "Chrome Browser",
        note_name: None,
        platform_name: Platform::CHROME_EXTENSION,
        state: sync_state::CONNECTED,
        allow_send: true,
        allow_receive: true,
    });

    let text_id = h.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "sync me".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let remote_id = h.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "from peer".into(),
            None,
        )),
        true,
        paste_state::LOADED,
    );
    let loading_id = h.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "saving".into(),
            None,
        )),
        false,
        paste_state::LOADING,
    );
    let deleted_id = h.insert_item(
        PasteItem::Text(create::text(vec!["text/plain".into()], "gone".into(), None)),
        false,
        paste_state::LOADED,
    );
    h.paste_dao.mark_delete_paste_data(deleted_id).unwrap();

    let external_dir = tempfile::tempdir().unwrap();
    let file_path = external_dir.path().join("send.txt");
    std::fs::write(&file_path, b"file payload").unwrap();
    let add_file = h
        .call(
            "add_to_clipboard",
            json!({"content": file_path.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert!(add_file.is_error.is_none());
    let file_id = h
        .paste_dao
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;

    // Every security boundary rejection must fail BEFORE calling the bridge!
    let rejected_cases = [
        (json!({"device_id": "peer-ok"}), "positive integer"),
        (
            json!({"paste_id": 0, "device_id": "peer-ok"}),
            "positive integer",
        ),
        (json!({"paste_id": text_id}), "required"),
        (json!({"paste_id": text_id, "device_id": "   "}), "required"),
        (
            json!({"paste_id": text_id, "device_id": "local-inst"}),
            "same device",
        ),
        (
            json!({"paste_id": 999_999, "device_id": "peer-ok"}),
            "No paste item found",
        ),
        (
            json!({"paste_id": deleted_id, "device_id": "peer-ok"}),
            "No paste item found",
        ),
        (
            json!({"paste_id": loading_id, "device_id": "peer-ok"}),
            "still being saved",
        ),
        (
            json!({"paste_id": remote_id, "device_id": "peer-ok"}),
            "only local",
        ),
        (
            json!({"paste_id": text_id, "device_id": "unknown-peer"}),
            "unknown device",
        ),
        (
            json!({"paste_id": text_id, "device_id": "peer-nosend"}),
            "disabled",
        ),
        (
            json!({"paste_id": text_id, "device_id": "peer-offline"}),
            "not connected",
        ),
        (
            json!({"paste_id": file_id, "device_id": "peer-ext"}),
            "browser extension",
        ),
    ];
    for (args, expected_substr) in rejected_cases {
        let res = h.call("sync_paste_to_device", args.clone()).await;
        assert_eq!(res.is_error, Some(true), "should reject {args}");
        assert!(
            first_text(&res).contains(expected_substr),
            "for {args}, expected '{expected_substr}' in '{}'",
            first_text(&res)
        );
    }
    assert!(
        h.bridge.sync_calls().is_empty(),
        "rejected sync requests must never invoke bridge"
    );

    // Valid non-file paste routes with is_file_type = false (including to extension).
    let ok_text = h
        .call(
            "sync_paste_to_device",
            json!({"paste_id": text_id, "device_id": "peer-ok"}),
        )
        .await;
    assert!(ok_text.is_error.is_none(), "{}", first_text(&ok_text));
    assert!(first_text(&ok_text).contains("Successfully synced paste item"));

    let ok_ext = h
        .call(
            "sync_paste_to_device",
            json!({"paste_id": text_id, "device_id": "peer-ext"}),
        )
        .await;
    assert!(ok_ext.is_error.is_none(), "{}", first_text(&ok_ext));

    // Valid MCP-created file paste routes with is_file_type = true.
    let ok_file = h
        .call(
            "sync_paste_to_device",
            json!({"paste_id": file_id, "device_id": "peer-ok"}),
        )
        .await;
    assert!(ok_file.is_error.is_none(), "{}", first_text(&ok_file));

    assert_eq!(
        h.bridge.sync_calls(),
        vec![
            (text_id, false, "peer-ok".to_owned()),
            (text_id, false, "peer-ext".to_owned()),
            (file_id, true, "peer-ok".to_owned()),
        ]
    );

    // Transport failure from bridge surfaces cleanly as tool error.
    h.bridge.set_sync_error(Some("Timed out waiting for peer."));
    let failed = h
        .call(
            "sync_paste_to_device",
            json!({"paste_id": text_id, "device_id": "peer-ok"}),
        )
        .await;
    assert_eq!(failed.is_error, Some(true));
    assert!(first_text(&failed).contains("Timed out"));

    // Standalone server without app_bridge returns a clean unavailable error.
    let standalone = ToolHarness::without_bridge();
    standalone.add_device(DeviceSpec {
        id: "peer-ok",
        name: "MacBook Pro",
        note_name: None,
        platform_name: Platform::MACOS,
        state: sync_state::CONNECTED,
        allow_send: true,
        allow_receive: true,
    });
    let pid = standalone.insert_item(
        PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "standalone".into(),
            None,
        )),
        false,
        paste_state::LOADED,
    );
    let unavailable = standalone
        .call(
            "sync_paste_to_device",
            json!({"paste_id": pid, "device_id": "peer-ok"}),
        )
        .await;
    assert_eq!(unavailable.is_error, Some(true));
    assert!(first_text(&unavailable).contains("unavailable"));
}

#[tokio::test]
async fn add_to_clipboard_rejects_symlinks_special_files_oversized_trees_and_protected_dirs() {
    let h = ToolHarness::new();
    let config_root = tempfile::tempdir().unwrap();
    let config_dir = config_root.path().join("CrossPasteConfig");
    std::fs::create_dir_all(&config_dir).unwrap();
    let secure_data = config_dir.join("secure.data");
    std::fs::write(&secure_data, b"encrypted-device-key").unwrap();
    let config_json = config_dir.join("config.json");
    std::fs::write(&config_json, b"{}").unwrap();
    h.bridge.set_protected_paths(vec![config_dir.clone()]);

    let external_dir = tempfile::tempdir().unwrap();
    let normal_file = external_dir.path().join("note.txt");
    std::fs::write(&normal_file, b"hello world").unwrap();
    let normal_png = external_dir.path().join("pic.png");
    std::fs::write(&normal_png, b"\x89PNG\r\n\x1a\nfake").unwrap();

    // 1. Paths inside CrossPaste's storage root (`h.data_dir`) or configured protected dirs are denied.
    let db_path = h.data_dir.join(DB_NAME);
    let data_subdir_file = h.data_dir.join("nested").join("secret.txt");
    std::fs::create_dir_all(data_subdir_file.parent().unwrap()).unwrap();
    std::fs::write(&data_subdir_file, b"internal").unwrap();
    let traversed_secure = config_root
        .path()
        .join("sibling")
        .join("..")
        .join("CrossPasteConfig")
        .join("secure.data");

    for denied in [
        db_path.clone(),
        data_subdir_file,
        h.data_dir.clone(),
        secure_data.clone(),
        config_json,
        config_dir.clone(),
        traversed_secure,
        // Parent directory containing CrossPaste's config dir must also be rejected so a recursive
        // directory walk cannot index `secure.data`.
        config_root.path().to_path_buf(),
    ] {
        let res = h
            .call(
                "add_to_clipboard",
                json!({"content": denied.to_string_lossy(), "type": "file"}),
            )
            .await;
        assert_eq!(
            res.is_error,
            Some(true),
            "protected path {} must be rejected",
            denied.display()
        );
        assert!(
            first_text(&res).contains("Access denied"),
            "unexpected error for {}: {}",
            denied.display(),
            first_text(&res)
        );
    }

    // 2. Symlinks (direct file/image/dir, trailing-slash dir, nested in dir, and symlink ancestor
    //    into CrossPaste config dir) and special files (FIFO / /dev/zero) are rejected.
    #[cfg(unix)]
    {
        let file_link = external_dir.path().join("link.txt");
        std::os::unix::fs::symlink(&normal_file, &file_link).unwrap();
        let img_link = external_dir.path().join("link.png");
        std::os::unix::fs::symlink(&normal_png, &img_link).unwrap();
        let real_sub = external_dir.path().join("real_sub");
        std::fs::create_dir(&real_sub).unwrap();
        std::fs::write(real_sub.join("a.txt"), b"abc").unwrap();
        let dir_link = external_dir.path().join("dir_link");
        std::os::unix::fs::symlink(&real_sub, &dir_link).unwrap();
        let dir_link_trailing = format!("{}/", dir_link.display());

        let dir_with_nested_link = external_dir.path().join("nested_link_dir");
        std::fs::create_dir(&dir_with_nested_link).unwrap();
        std::fs::write(dir_with_nested_link.join("ok.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink(&normal_file, dir_with_nested_link.join("escape.txt")).unwrap();

        let alias_to_config = external_dir.path().join("cfg_alias");
        std::os::unix::fs::symlink(&config_dir, &alias_to_config).unwrap();
        let via_alias = alias_to_config.join("secure.data");

        for (item_type, target) in [
            ("file", file_link.to_string_lossy().into_owned()),
            ("image", img_link.to_string_lossy().into_owned()),
            ("file", dir_link.to_string_lossy().into_owned()),
            ("file", dir_link_trailing),
            ("file", dir_with_nested_link.to_string_lossy().into_owned()),
            ("file", via_alias.to_string_lossy().into_owned()),
        ] {
            let res = h
                .call(
                    "add_to_clipboard",
                    json!({"content": target, "type": item_type}),
                )
                .await;
            assert_eq!(
                res.is_error,
                Some(true),
                "symlink target ({item_type}) {target} must be rejected"
            );
        }

        // Named pipe (FIFO) at root and inside a directory must fail immediately without blocking.
        let fifo_file = external_dir.path().join("pipe.fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo_file)
                .status()
                .unwrap()
                .success()
        );
        let fifo_img = external_dir.path().join("pipe.png");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo_img)
                .status()
                .unwrap()
                .success()
        );
        let dir_with_fifo = external_dir.path().join("dir_with_fifo");
        std::fs::create_dir(&dir_with_fifo).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(dir_with_fifo.join("inner.fifo"))
                .status()
                .unwrap()
                .success()
        );

        for (item_type, target) in [
            ("file", fifo_file.to_string_lossy().into_owned()),
            ("image", fifo_img.to_string_lossy().into_owned()),
            ("file", dir_with_fifo.to_string_lossy().into_owned()),
            ("file", "/dev/zero".to_owned()),
        ] {
            let res = h
                .call(
                    "add_to_clipboard",
                    json!({"content": target, "type": item_type}),
                )
                .await;
            assert_eq!(
                res.is_error,
                Some(true),
                "special file ({item_type}) {target} must be rejected"
            );
        }
    }

    // 3. Oversized directory depth, entry count, and single-file size are rejected.
    let deep_root = external_dir.path().join("too_deep");
    let mut cursor = deep_root.clone();
    for level in 0..=MCP_FILE_TREE_MAX_DEPTH {
        cursor = cursor.join(format!("d{level}"));
    }
    std::fs::create_dir_all(&cursor).unwrap();
    std::fs::write(cursor.join("leaf.txt"), b"x").unwrap();
    let deep_res = h
        .call(
            "add_to_clipboard",
            json!({"content": deep_root.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert_eq!(deep_res.is_error, Some(true));
    assert!(
        first_text(&deep_res).contains("depth"),
        "{}",
        first_text(&deep_res)
    );

    let wide_root = external_dir.path().join("too_many_entries");
    std::fs::create_dir(&wide_root).unwrap();
    for i in 0..=MCP_FILE_TREE_MAX_ENTRIES {
        std::fs::write(wide_root.join(format!("f{i}.txt")), b"1").unwrap();
    }
    let wide_res = h
        .call(
            "add_to_clipboard",
            json!({"content": wide_root.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert_eq!(wide_res.is_error, Some(true));
    assert!(
        first_text(&wide_res).contains("entry count"),
        "{}",
        first_text(&wide_res)
    );

    let sparse_huge = external_dir.path().join("huge.bin");
    let huge_f = std::fs::File::create(&sparse_huge).unwrap();
    huge_f
        .set_len(MCP_FILE_TREE_MAX_SINGLE_FILE_BYTES + 1)
        .unwrap();
    drop(huge_f);
    let huge_res = h
        .call(
            "add_to_clipboard",
            json!({"content": sparse_huge.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert_eq!(huge_res.is_error, Some(true));
    assert!(
        first_text(&huge_res).contains("single-file size"),
        "{}",
        first_text(&huge_res)
    );

    // 4. Normal regular file and regular directory outside protected paths still succeed.
    let ok_file = h
        .call(
            "add_to_clipboard",
            json!({"content": normal_file.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert!(ok_file.is_error.is_none(), "{}", first_text(&ok_file));

    let ok_dir_path = external_dir.path().join("regular_folder");
    std::fs::create_dir(&ok_dir_path).unwrap();
    std::fs::write(ok_dir_path.join("hello.txt"), b"ok").unwrap();
    let ok_dir = h
        .call(
            "add_to_clipboard",
            json!({"content": ok_dir_path.to_string_lossy(), "type": "file"}),
        )
        .await;
    assert!(ok_dir.is_error.is_none(), "{}", first_text(&ok_dir));
}
