//! Capture parity with the Kotlin desktop: every `pasteboards` case of
//! `kotlin_pasteboard_golden.json` is written to a private named pasteboard, read by the macOS
//! reader, and captured into an in-memory database and a temporary storage directory; the
//! released row and the files left in storage must match what Kotlin released from the same
//! native content, except the cases in [`DIVERGENCES`]. The general pasteboard is never
//! touched.
//!
//! The file cases' files are recreated at the fixture's `fixtureFiles` path from its `files`.
//! Kotlin re-encodes a copied clipboard image (`image/...` identifiers) with the JDK's ImageIO,
//! so its bytes (hash and size) cannot match; re-encoded images are compared by format and pixel
//! size instead, while copied image files (`FilesToImagesPlugin`) keep their exact bytes. Random
//! file names and the date directory are masked.
//!
//! The content is written by `tools/fixture-gen/pasteboard.js` in a separate `osascript`
//! process, as the Kotlin fixture generator wrote it and as another application would. Written
//! from this process, AppKit would serve some types itself (plain text converted from RTF-only
//! content, requested synchronously from a background thread), which no capture sees.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use base64::Engine;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::codec;
use crosspaste_core::paste::{PasteItem, paste_state};
use crosspaste_core::time::{local_ymd, now_epoch_millis};
use crosspaste_platform::pasteboard::{NamedPasteboard, Pasteboard};
use crosspaste_storage::Database;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use serde_json::{Value, json};

use super::paste_release_service::PasteReleaseService;
use super::plugin::process_plugin::process_plugins;
use super::plugin::type_plugin::FilePluginDependencies;
use super::plugin::type_plugin::type_plugins;
use super::transferable_consumer::TransferableConsumer;
use super::{PasteSourceContext, system_image_writer};
use crate::sync::paste_receive::non_file_limit_bytes;

const PASTEBOARD_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tools/fixture-gen/pasteboard.js"
);

/// Kotlin `DesktopAppConfig.maxNonFilePasteSize`'s default, which the fixture generator used.
const MAX_NON_FILE_PASTE_SIZE: i64 = 8;

/// The generator's `maxBackupFileSize`, so its `big.bin` is kept by reference.
const MAX_BACKUP_FILE_SIZE: i64 = 1;

/// The generator's `appInstanceId`, which managed paths start with.
const APP_INSTANCE_ID: &str = "fixture-app";

const GOLDEN: &str =
    include_str!("../../../crosspaste-core/tests/fixtures/kotlin_pasteboard_golden.json");

/// Cases whose released row differs from Kotlin's (see `docs/rewrite/divergences/capture.md`),
/// with the reason. The test fails if one starts to match.
const DIVERGENCES: &[(&str, &str)] = &[
    (
        "text_invalid_sequences",
        "Java's UTF-8 decoder replaces an encoded surrogate with one U+FFFD, Rust with three",
    ),
    ("html_crlf", "AWT turns the HTML's CRLF into LF"),
    ("html_nul", "AWT cuts the HTML at the first NUL"),
    (
        "html_ms_format",
        "Kotlin unwraps a CF_HTML header and re-serializes it with ksoup; on macOS the HTML is \
         kept as the pasteboard holds it (CF_HTML is unwrapped by the Windows reader)",
    ),
    (
        "file_images",
        "AWT's file list holds only the first file when it is an image; AppKit lists both",
    ),
    (
        "file_image_and_text_file",
        "AWT's file list holds only the first file when it is an image; AppKit lists both",
    ),
    (
        "file_missing",
        "AWT drops a file list (and its URL) naming a missing file and keeps the icon as an \
         image; AppKit lists the file, which fails to copy, so the text and URL remain",
    ),
    (
        "image_tiff",
        "AWT scales a TIFF by its resolution (4x3 pixels at 1 dpi become 288x216); ImageIO \
         keeps the pixel size",
    ),
    (
        "image_html_jpeg_upper",
        "AWT scales a TIFF by its resolution (4x3 pixels at 1 dpi become 288x216); ImageIO \
         keeps the pixel size",
    ),
];

/// A named pasteboard for one test, unique to this process.
fn named_pasteboard(name: &str) -> NamedPasteboard {
    NamedPasteboard::new(&format!(
        "com.crosspaste.golden.{name}.{}",
        std::process::id()
    ))
}

/// Replaces the named pasteboard's content from another process. `items` is the fixture's
/// form: one array per item of `{"type", "data" (base64)}`.
fn write_from_another_process(name: &str, items: &Value) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), json!({ "items": items }).to_string()).unwrap();
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", PASTEBOARD_HELPER, "set"])
        .arg(file.path())
        .arg(format!(
            "com.crosspaste.golden.{name}.{}",
            std::process::id()
        ))
        .output()
        .expect("run osascript");
    assert!(
        output.status.success(),
        "pasteboard.js set failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn consumer(storage_root: &Path) -> (Arc<SqlPasteDao>, Arc<TransferableConsumer>) {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: APP_INSTANCE_ID.into(),
        app_version: "1.0.0".into(),
        app_revision: "fixture".into(),
        user_name: "fixture".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(storage_root.to_path_buf()));
    let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
    let release = Arc::new(PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(
            non_file_limit_bytes(MAX_NON_FILE_PASTE_SIZE),
            storage.clone(),
        ),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        APP_INSTANCE_ID.into(),
        dao.clone(),
        release,
        type_plugins(FilePluginDependencies {
            app_instance_id: APP_INSTANCE_ID.into(),
            max_backup_file_size: MAX_BACKUP_FILE_SIZE,
            user_data_path_provider: storage,
            image_writer: system_image_writer(),
        }),
    ));
    (dao, consumer)
}

/// The generator's `bytes(len, seed)`.
fn bytes(size: usize, seed: usize) -> Vec<u8> {
    (0..size).map(|i| ((i * 31 + seed) & 0xff) as u8).collect()
}

/// Recreates the files the file cases put on the pasteboard.
fn create_fixture_files(golden: &Value) {
    let root = Path::new(golden["fixtureFiles"].as_str().unwrap());
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    for file in golden["files"].as_array().unwrap() {
        let path = root.join(file["path"].as_str().unwrap());
        let target = || file["target"].as_str().unwrap();
        match file["kind"].as_str().unwrap() {
            "file" => std::fs::write(
                &path,
                bytes(
                    file["size"].as_u64().unwrap() as usize,
                    file["seed"].as_u64().unwrap() as usize,
                ),
            )
            .unwrap(),
            "png" => std::fs::write(
                &path,
                codec::base64_decode(file["data"].as_str().unwrap()).unwrap(),
            )
            .unwrap(),
            "text" => std::fs::write(&path, target()).unwrap(),
            "dir" => std::fs::create_dir_all(&path).unwrap(),
            "link" => std::os::unix::fs::symlink(target(), &path).unwrap(),
            kind => panic!("unknown kind {kind}"),
        }
    }
}

/// Replaces each hyphenated UUID (a random image name) with `{uuid}`.
fn mask_uuids(text: &str) -> String {
    let bytes = text.as_bytes();
    let is_uuid = |s: &[u8]| {
        s.len() == 36
            && s.iter().enumerate().all(|(i, &b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
            })
    };
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if i + 36 <= bytes.len() && is_uuid(&bytes[i..i + 36]) {
            out.push_str("{uuid}");
            i += 36;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Whether a stored item was re-encoded from clipboard image pixels (`DesktopImageTypePlugin`,
/// whose identifiers start with `image`) rather than copied as files (`FilesToImagesPlugin`).
fn is_reencoded_image(item: &Value) -> bool {
    item["type"] == 4
        && item["identifiers"]
            .as_str()
            .is_some_and(|ids| ids.split(',').any(|id| id.starts_with("image")))
}

/// The `images/...` storage paths belonging to re-encoded image items in `released` (with UUIDs
/// already masked and `{date}` substituted).
fn reencoded_image_paths(released: &Value) -> HashSet<String> {
    let mut paths = HashSet::new();
    if released.is_null() {
        return paths;
    }
    let mut items = vec![released["pasteAppearItem"].as_str().unwrap().to_owned()];
    let collection: Vec<String> =
        serde_json::from_str(released["pasteCollection"].as_str().unwrap()).unwrap();
    items.extend(collection);
    for raw in items {
        let item: Value = serde_json::from_str(&mask_uuids(&raw)).unwrap();
        if is_reencoded_image(&item)
            && let Some(rel_list) = item["relativePathList"].as_array()
        {
            for rel in rel_list.iter().filter_map(Value::as_str) {
                paths.insert(format!("images/{rel}"));
            }
        }
    }
    paths
}

/// A stored item with a re-encoded image's bytes (its hash and sizes) masked.
fn mask_item(stored: &str) -> Value {
    let mut item: Value = serde_json::from_str(&mask_uuids(stored)).unwrap();
    if is_reencoded_image(&item) {
        item["hash"] = json!("*");
        item["size"] = json!("*");
        if let Some(trees) = item["fileInfoTreeMap"].as_object_mut() {
            for tree in trees.values_mut() {
                tree["hash"] = json!("*");
                tree["size"] = json!("*");
            }
        }
    }
    item
}

/// A released row as the comparison sees it: items parsed and masked, and the row's hash and
/// size masked only when a re-encoded image contributes to them.
fn mask_released(released: &Value) -> Value {
    if released.is_null() {
        return Value::Null;
    }
    let appear = mask_item(released["pasteAppearItem"].as_str().unwrap());
    let collection: Vec<String> =
        serde_json::from_str(released["pasteCollection"].as_str().unwrap()).unwrap();
    let collection: Vec<Value> = collection.iter().map(|item| mask_item(item)).collect();
    let appear_reencoded = is_reencoded_image(&appear);
    let any_reencoded = appear_reencoded || collection.iter().any(is_reencoded_image);
    json!({
        "pasteAppearItem": appear,
        "pasteCollection": collection,
        "pasteType": released["pasteType"],
        "size": if any_reencoded { json!("*") } else { released["size"].clone() },
        "hash": if appear_reencoded { json!("*") } else { released["hash"].clone() },
    })
}

/// An image's format from its first bytes.
fn image_format(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xFF, 0xD8, 0xFF, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'B', b'M', ..] => "bmp",
        [b'M', b'M', 0, 0x2A, ..] | [b'I', b'I', 0x2A, 0, ..] => "tiff",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "webp",
        _ => "unknown",
    }
}

/// Every file left in storage: the path under the storage root, with, for a copied file (or a
/// copied image file moved by `FilesToImagesPlugin`), its exact size and hash, and for a
/// re-encoded clipboard image, its format and pixel size.
fn stored_files(storage: &Path, reencoded_paths: &HashSet<String>) -> Vec<Value> {
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(storage, &mut paths);
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let relative = path.strip_prefix(storage).unwrap().to_string_lossy();
            let bytes = std::fs::read(path).unwrap();
            stored_file(&relative, &bytes, None, reencoded_paths)
        })
        .collect()
}

/// One stored file as the comparison sees it. `kotlin` is the fixture's entry (with the first
/// bytes and the size Kotlin's ImageIO read) when the file is Kotlin's.
fn stored_file(
    path: &str,
    bytes: &[u8],
    kotlin: Option<&Value>,
    reencoded_paths: &HashSet<String>,
) -> Value {
    let path = mask_uuids(&path.replace(&local_ymd(now_epoch_millis()), "{date}"));
    if reencoded_paths.contains(&path) {
        let (format, size) = match kotlin {
            Some(kotlin) => (
                image_format(&hex(kotlin["magic"].as_str().unwrap())),
                json!([kotlin["width"], kotlin["height"]]),
            ),
            None => (
                image_format(bytes),
                system_image_writer()
                    .decode_rgba(bytes)
                    .map_or(Value::Null, |img| json!([img.width, img.height])),
            ),
        };
        json!({ "path": path, "format": format, "pixels": size })
    } else {
        match kotlin {
            Some(kotlin) => json!({ "path": path, "size": kotlin["size"], "hash": kotlin["hash"] }),
            None => json!({
                "path": path,
                "size": bytes.len(),
                "hash": codec::hash_reader(bytes).unwrap(),
            }),
        }
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// What Kotlin left in storage, in the form [`stored_files`] gives.
fn kotlin_stored_files(case: &Value, reencoded_paths: &HashSet<String>) -> Vec<Value> {
    let mut files: Vec<Value> = case["storedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            stored_file(
                file["path"].as_str().unwrap(),
                &[],
                Some(file),
                reencoded_paths,
            )
        })
        .collect();
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    files
}

/// What a case released, masked as [`mask_released`] does, and the files it left in storage.
fn capture(items: &Value, name: &str) -> Value {
    let pasteboard = named_pasteboard(name);
    write_from_another_process(name, items);
    let contents = pasteboard.read();
    pasteboard.release();

    let storage = tempfile::tempdir().unwrap();
    let (dao, consumer) = consumer(storage.path());
    if let Some(contents) = contents {
        consumer
            .consume(&contents, PasteSourceContext::default())
            .unwrap();
    }
    let rows = dao.get_paste_data_list(10).unwrap();
    let released = rows
        .into_iter()
        .find(|p| p.paste_state == paste_state::LOADED)
        .map_or(Value::Null, |row| {
            json!({
                "pasteAppearItem": row.paste_appear_item.as_ref().unwrap().to_stored_json()
                    .replace(&local_ymd(now_epoch_millis()), "{date}"),
                "pasteCollection": row.paste_collection.to_stored_json()
                    .replace(&local_ymd(now_epoch_millis()), "{date}"),
                "pasteType": row.paste_type,
                "size": row.size,
                "hash": row.hash,
            })
        });
    let reencoded_paths = reencoded_image_paths(&released);
    json!({
        "released": mask_released(&released),
        "storedFiles": stored_files(storage.path(), &reencoded_paths),
    })
}

#[test]
fn captures_release_what_kotlin_released() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    create_fixture_files(&golden);
    let mut mismatches = Vec::new();
    for case in golden["pasteboards"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let rust = capture(&case["items"], name);
        let kotlin_reencoded = reencoded_image_paths(&case["released"]);
        let kotlin = json!({
            "released": mask_released(&case["released"]),
            "storedFiles": kotlin_stored_files(case, &kotlin_reencoded),
        });
        let divergent = DIVERGENCES.iter().any(|(n, _)| *n == name);
        if divergent {
            assert_ne!(rust, kotlin, "no longer divergent: {name}");
        } else if rust != kotlin {
            mismatches.push(format!("{name}:\n  kotlin {kotlin}\n  rust   {rust}"));
        }
    }
    let _ = std::fs::remove_dir_all(golden["fixtureFiles"].as_str().unwrap());
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// The polling service, on real AppKit from the runtime's threads: a write from another process
/// after start is recorded within a few polls. (The pre-launch skip depends on which poll sees
/// the content first, so it is tested deterministically against a fake pasteboard.)
#[tokio::test(flavor = "multi_thread")]
async fn the_polling_service_records_a_change_on_a_named_pasteboard() {
    use super::pasteboard_service::{PasteboardConfig, PasteboardService};
    use super::plugin::type_plugin::{FilePluginDependencies, PasteWriteScope, type_plugins};
    use super::source_exclusion::DesktopSourceExclusionService;
    use super::transferable_producer::TransferableProducer;

    let name = "polling";
    let text = |value: &str| {
        let data = base64::engine::general_purpose::STANDARD.encode(value);
        json!([[{ "type": "public.utf8-plain-text", "data": data }]])
    };
    let pasteboard = named_pasteboard(name);

    let storage = tempfile::tempdir().unwrap();
    let (dao, consumer) = consumer(storage.path());
    let producer = Arc::new(TransferableProducer::new(type_plugins(
        FilePluginDependencies {
            app_instance_id: "fixture-app".into(),
            max_backup_file_size: 32,
            user_data_path_provider: Arc::new(UserDataPathProvider::new(
                storage.path().to_path_buf(),
            )),
            image_writer: super::system_image_writer(),
        },
    )));
    let initial_change_count = pasteboard.change_count();
    let service = Arc::new(PasteboardService::new(
        Arc::new(pasteboard.clone()),
        consumer,
        producer,
        DesktopSourceExclusionService::new("[]", "[]"),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: initial_change_count,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: crate::config::ContentTypeFlags::all_enabled(),
        },
    ));
    service.start();
    // Wait for the initial poll (first_read = true) to complete after AppKit is already warm.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    write_from_another_process(name, &text("after start"));

    let mut texts = Vec::new();
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        texts = dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .filter(|p| p.paste_state == paste_state::LOADED)
            .filter_map(|p| match p.paste_appear_item {
                Some(PasteItem::Text(t)) => Some(t.text),
                _ => None,
            })
            .collect();
        if !texts.is_empty() {
            break;
        }
    }
    assert_eq!(texts, ["after start"]);

    // Writing through the service updates the real named pasteboard and is not re-captured.
    let written_item = PasteItem::Text(crosspaste_core::paste::create::text(
        vec!["Unicode String".into()],
        "written by crosspaste".into(),
        None,
    ));
    assert!(service.try_write_pasteboard_item(&written_item, true).await);
    assert!(service.is_owner());
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let after_write_texts: Vec<String> = dao
        .get_paste_data_list(10)
        .unwrap()
        .into_iter()
        .filter(|p| p.paste_state == paste_state::LOADED)
        .filter_map(|p| match p.paste_appear_item {
            Some(PasteItem::Text(t)) => Some(t.text),
            _ => None,
        })
        .collect();
    service.stop();
    pasteboard.release();
    assert_eq!(after_write_texts, ["after start"]);
}

#[test]
fn masks_only_reencoded_images_not_copied_image_files() {
    let copied_image = json!({
        "pasteAppearItem": "{\"type\":4,\"identifiers\":\"application/x-java-file-list\",\"count\":1,\"hash\":\"item-h\",\"size\":104,\"relativePathList\":[\"fixture-app/{date}/1/one.png\"],\"fileInfoTreeMap\":{\"one.png\":{\"type\":\"file\",\"size\":104,\"hash\":\"file-h\"}}}",
        "pasteCollection": "[]",
        "pasteType": 4,
        "size": 104,
        "hash": "item-h",
    });
    let masked_copy = mask_released(&copied_image);
    assert_eq!(masked_copy["hash"], "item-h");
    assert_eq!(masked_copy["size"], 104);
    assert_eq!(masked_copy["pasteAppearItem"]["hash"], "item-h");
    let copy_paths = reencoded_image_paths(&copied_image);
    assert!(copy_paths.is_empty());
    assert_eq!(
        stored_file(
            "images/fixture-app/{date}/1/one.png",
            b"png",
            None,
            &copy_paths
        )["size"],
        3
    );

    let reencoded = json!({
        "pasteAppearItem": "{\"type\":4,\"identifiers\":\"image/x-java-image\",\"count\":1,\"hash\":\"enc-h\",\"size\":660,\"relativePathList\":[\"fixture-app/{date}/1/photo.jpg\"],\"fileInfoTreeMap\":{\"photo.jpg\":{\"type\":\"file\",\"size\":660,\"hash\":\"jpg-h\"}}}",
        "pasteCollection": "[]",
        "pasteType": 4,
        "size": 660,
        "hash": "enc-h",
    });
    let masked_reencoded = mask_released(&reencoded);
    assert_eq!(masked_reencoded["hash"], "*");
    assert_eq!(masked_reencoded["size"], "*");
    assert_eq!(masked_reencoded["pasteAppearItem"]["hash"], "*");
    let enc_paths = reencoded_image_paths(&reencoded);
    assert_eq!(
        stored_file(
            "images/fixture-app/{date}/1/photo.jpg",
            b"\xFF\xD8\xFF",
            None,
            &enc_paths,
        )["format"],
        "jpeg"
    );
}
