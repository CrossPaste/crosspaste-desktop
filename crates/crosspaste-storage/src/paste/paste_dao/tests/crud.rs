use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_core::time::now_epoch_millis;

use super::super::DAY_MILLIS;
use super::super::test_support::text_paste;
use super::{fixture, terms, text_item};

#[test]
fn reads_a_row_back_by_state() {
    let f = fixture();
    let paste = text_paste("test retrieval");
    let id = f.insert(paste.clone());

    let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    assert_eq!(read.id, id);
    assert_eq!(read.paste_appear_item, paste.paste_appear_item);
    assert_eq!(
        (read.paste_type, &read.hash),
        (paste.paste_type, &paste.hash)
    );
    assert_eq!(read.paste_state, paste_state::LOADED);
    assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());
    assert!(f.dao.get_loading_paste_data(id).unwrap().is_none());
    assert!(f.dao.get_delete_paste_data(id).unwrap().is_none());
    assert!(f.dao.get_no_delete_paste_data(99999).unwrap().is_none());

    let loading = f.insert_with_state("loading", paste_state::LOADING);
    assert_eq!(
        f.dao
            .get_loading_paste_data(loading)
            .unwrap()
            .unwrap()
            .paste_state,
        paste_state::LOADING
    );
}

#[test]
fn state_updates_move_rows_between_lookups() {
    let f = fixture();
    let id = f.insert_with_state("hello", paste_state::LOADING);
    f.dao.update_paste_state(id, paste_state::LOADED).unwrap();
    assert!(f.dao.get_loaded_paste_data(id).unwrap().is_some());

    f.dao.update_paste_state(id, paste_state::DELETED).unwrap();
    assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_none());
    assert_eq!(
        f.dao
            .get_delete_paste_data(id)
            .unwrap()
            .unwrap()
            .paste_state,
        paste_state::DELETED
    );
    assert!(f.dao.filter_existing_ids(&[id]).unwrap().is_empty());
}

#[test]
fn update_create_time_moves_to_now() {
    let f = fixture();
    let id = f.insert_at("old", 1_000);
    f.dao.update_create_time(id).unwrap();
    assert!(
        f.dao
            .get_no_delete_paste_data(id)
            .unwrap()
            .unwrap()
            .create_time
            > 1_000
    );
}

#[test]
fn update_create_time_relocates_open_graph_and_handles_tz_shift_and_size_saturation() {
    let f = fixture();
    let url_item = PasteItem::Url(create::url(Vec::new(), "https://example.com/s4", None));
    let old_time = 1_700_000_000_000_i64; // 2023-11-14
    let id = f.insert(PasteData {
        paste_type: PasteType::URL.code,
        paste_appear_item: Some(url_item.clone()),
        paste_collection: PasteCollection {
            paste_items: vec![url_item.clone()],
        },
        create_time: old_time,
        size: i64::MAX,
        ..text_paste("s4")
    });
    let old_paste = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    let old_og = crate::paste::files::url_rendering_target_path(
        &url_item,
        &old_paste.paste_coordinate(),
        f.dao.user_data_path_provider(),
    )
    .unwrap();
    std::fs::create_dir_all(old_og.parent().unwrap()).unwrap();
    std::fs::write(&old_og, b"png").unwrap();

    // Updating create_time across a date boundary relocates the OpenGraph preview directory.
    f.dao.update_create_time(id).unwrap();
    let updated = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    assert!(!old_og.exists());
    let resolved = crate::paste::files::url_rendering_file_path(
        &url_item,
        &updated.paste_coordinate(),
        f.dao.user_data_path_provider(),
    )
    .expect("relocated OpenGraph image must remain discoverable");
    assert_eq!(std::fs::read(&resolved).unwrap(), b"png");

    // Timezone ±1-day shift lookup & cleanup: query with +1 day coordinate still resolves & cleans.
    let mut shifted_coord = updated.paste_coordinate();
    shifted_coord.create_time += 24 * 60 * 60 * 1000;
    assert_eq!(
        crate::paste::files::url_rendering_file_path(
            &url_item,
            &shifted_coord,
            f.dao.user_data_path_provider(),
        ),
        Some(resolved.clone())
    );
    let mut shifted_paste = updated.clone();
    shifted_paste.create_time = shifted_coord.create_time;
    f.dao
        .user_data_path_provider()
        .delete_paste_directories(&shifted_paste);
    assert!(!resolved.exists());

    // Extreme sizes saturate cleanly in stats and cumulative cleanup cursor instead of overflowing.
    let mut huge_text = create::text(Vec::new(), "huge".into(), None);
    huge_text.size = i64::MAX;
    let huge_item = PasteItem::Text(huge_text);
    for _ in 0..2 {
        f.insert(PasteData {
            paste_type: PasteType::TEXT.code,
            paste_appear_item: Some(huge_item.clone()),
            paste_collection: PasteCollection {
                paste_items: vec![huge_item.clone()],
            },
            size: i64::MAX,
            ..text_paste("huge")
        });
    }
    let stats = f.dao.get_paste_resource_info(None).unwrap();
    assert_eq!(stats.paste_size, i64::MAX);
    assert_eq!(stats.text_size, i64::MAX);
    assert!(
        f.dao
            .find_clean_boundary_by_cumulative_size(1_024)
            .unwrap()
            .is_some()
    );
}

#[test]
fn unreadable_appear_item_reads_as_none() {
    let f = fixture();
    let id = f.insert_text("hello");
    f.database
        .connection()
        .execute(
            "UPDATE PasteDataEntity SET pasteAppearItem = '{\"type\":\"nope\"}' WHERE id = ?",
            [id],
        )
        .unwrap();
    assert_eq!(
        f.dao
            .get_no_delete_paste_data(id)
            .unwrap()
            .unwrap()
            .paste_appear_item,
        None
    );
}

#[test]
fn same_hash_lookup_ignores_rows_that_are_still_loading() {
    let f = fixture();
    let paste = text_paste("same");
    let loaded = f.insert(paste.clone());
    f.insert(PasteData {
        paste_state: paste_state::LOADING,
        ..paste.clone()
    });
    let new = f.insert(paste.clone());

    assert_eq!(
        f.dao
            .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
            .unwrap(),
        [loaded]
    );
}

/// Only rows from the last day are retired as duplicates.
#[test]
fn same_hash_lookup_ignores_rows_older_than_a_day() {
    let f = fixture();
    let paste = text_paste("same");
    f.insert(PasteData {
        create_time: now_epoch_millis() - 2 * DAY_MILLIS,
        ..paste.clone()
    });
    let new = f.insert(paste.clone());

    assert!(
        f.dao
            .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
            .unwrap()
            .is_empty()
    );
}

/// A tagged copy is kept: the user chose to keep that row.
#[test]
fn same_hash_lookup_ignores_tagged_rows() {
    let f = fixture();
    let paste = text_paste("same");
    let tagged = f.insert(paste.clone());
    let tag = f.tags.create_paste_tag("keep", 0).unwrap();
    f.tags.switch_pin_paste_tag(tagged, tag).unwrap();
    let new = f.insert(paste.clone());

    assert!(
        f.dao
            .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, new)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn same_hash_lookup_from_a_row_already_retired_finds_nothing() {
    let f = fixture();
    let paste = text_paste("same");
    // Two concurrent releases of the same content: both rows land first
    let first = f.insert(paste.clone());
    let second = f.insert(paste.clone());

    // The first release retires the second row ...
    assert_eq!(
        f.dao
            .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, first)
            .unwrap(),
        [second]
    );
    f.dao
        .update_paste_state(second, paste_state::DELETED)
        .unwrap();

    // ... so the second release must not retire the first one in turn
    assert!(
        f.dao
            .get_same_hash_paste_data_ids(&paste.hash, paste.paste_type, second)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn recent_same_hash_local_lookup_is_bounded_on_both_sides() {
    let f = fixture();
    let paste = text_paste("shot");
    let kept = f.insert(PasteData {
        create_time: 1_000,
        ..paste.clone()
    });
    f.insert(PasteData {
        create_time: 1_100,
        remote: true,
        ..paste.clone()
    });
    let probe = |min, max, exclude| {
        f.dao
            .get_recent_same_hash_local_paste_id(&paste.hash, paste.paste_type, min, max, exclude)
            .unwrap()
    };
    assert_eq!(probe(900, 1_200, -1), Some(kept));
    assert_eq!(probe(1_000, 1_200, -1), None);
    assert_eq!(probe(900, 1_200, kept), None);
}

#[test]
fn remote_loading_ids_exclude_local_and_finished_rows() {
    let f = fixture();
    let remote_loading = f.insert(PasteData {
        app_instance_id: "remote".into(),
        remote: true,
        paste_state: paste_state::LOADING,
        ..text_paste("a")
    });
    f.insert(PasteData {
        app_instance_id: "remote".into(),
        remote: true,
        ..text_paste("b")
    });
    f.insert_with_state("c", paste_state::LOADING);

    assert_eq!(
        f.dao.get_remote_loading_paste_ids().unwrap(),
        [remote_loading]
    );
}

#[test]
fn latest_loaded_skips_loading_rows() {
    let f = fixture();
    assert!(f.dao.get_latest_loaded_paste_data().unwrap().is_none());
    let loaded = f.insert_at("loaded", 1_000);
    f.insert(PasteData {
        create_time: 2_000,
        paste_state: paste_state::LOADING,
        ..text_paste("loading")
    });
    assert_eq!(
        f.dao.get_latest_loaded_paste_data().unwrap().unwrap().id,
        loaded
    );
}

#[test]
fn create_returns_new_ids_and_applies_the_state_override() {
    let f = fixture();
    let paste = text_paste("first");
    let first = f.dao.create_paste_data(&paste, None).unwrap();
    let second = f
        .dao
        .create_paste_data(&paste, Some(paste_state::LOADING))
        .unwrap();
    assert!(first > 0 && second > first);
    assert!(f.dao.get_loaded_paste_data(first).unwrap().is_some());
    assert!(f.dao.get_loading_paste_data(second).unwrap().is_some());
}

#[test]
fn create_indexes_the_source_and_the_item_words() {
    let f = fixture();
    let id = f
        .dao
        .create_paste_data(
            &PasteData {
                source: Some("Safari".into()),
                ..text_paste("Hello, World")
            },
            None,
        )
        .unwrap();
    assert_eq!(
        f.dao
            .get_no_delete_paste_data(id)
            .unwrap()
            .unwrap()
            .paste_search_content
            .as_deref(),
        Some("Safari hello world")
    );
}

#[test]
fn update_file_path_rewrites_items_and_search_text() {
    let f = fixture();
    let id = f.insert_text("before");
    let moved = PasteData {
        id,
        ..text_paste("after")
    };
    f.dao.update_file_path(&moved).unwrap();
    let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    assert_eq!(read.paste_appear_item, moved.paste_appear_item);
    assert_eq!(f.search(terms(&["after"])), [id]);
    assert!(f.search(terms(&["before"])).is_empty());
}

#[test]
fn appear_item_update_changes_the_item_and_hash() {
    let f = fixture();
    let id = f.insert_text("original");
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    let new_item = text_item("updated");

    assert!(
        f.dao
            .update_paste_appear_item_if_unchanged(
                &expected,
                &new_item,
                "updated",
                new_item.size() - expected.size
            )
            .unwrap()
    );
    let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    assert_eq!(read.hash, new_item.hash());
    assert_eq!(read.size, new_item.size());
    assert_eq!(f.search(terms(&["updated"])), [id]);
}

#[test]
fn content_update_replaces_item_and_collection_when_the_hash_matches() {
    let f = fixture();
    let paste = text_paste("original");
    let id = f.insert(paste.clone());
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    let new_item = text_item("edited");

    assert!(
        f.dao
            .update_paste_content(
                &expected,
                &new_item,
                &PasteCollection {
                    paste_items: vec![text_item("edited-flavor")],
                },
                "edited",
                new_item.size() - paste.size,
                &paste.hash,
            )
            .unwrap()
    );
    let read = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    assert_eq!(read.hash, new_item.hash());
    assert_eq!(read.paste_collection.paste_items.len(), 1);
}

#[test]
fn content_update_refuses_a_stale_hash_and_leaves_the_row_untouched() {
    let f = fixture();
    let paste = text_paste("original");
    let id = f.insert(paste.clone());
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();

    assert!(
        !f.dao
            .update_paste_content(
                &expected,
                &text_item("edited"),
                &PasteCollection::default(),
                "edited",
                0,
                "stale-hash",
            )
            .unwrap()
    );
    assert_eq!(
        f.dao.get_no_delete_paste_data(id).unwrap().unwrap().hash,
        paste.hash
    );
}

#[test]
fn content_update_refuses_rows_that_are_deleted_or_still_loading() {
    let f = fixture();
    let deleted = text_paste("gone");
    let deleted_id = f.insert(deleted.clone());
    f.dao
        .update_paste_state(deleted_id, paste_state::DELETED)
        .unwrap();
    let loading = PasteData {
        paste_state: paste_state::LOADING,
        ..text_paste("loading")
    };
    let loading_id = f.insert(loading.clone());

    for expected in [
        PasteData {
            id: deleted_id,
            ..deleted
        },
        PasteData {
            id: loading_id,
            ..loading
        },
    ] {
        assert!(
            !f.dao
                .update_paste_content(
                    &expected,
                    &text_item("edited"),
                    &PasteCollection::default(),
                    "edited",
                    0,
                    &expected.hash,
                )
                .unwrap()
        );
    }
}

#[test]
fn metadata_cas_rejects_a_stale_item_even_when_its_hash_is_unchanged() {
    let f = fixture();
    let url = "https://example.com";
    let url_item = |title: Option<&str>| {
        let extra_info = title.map(|t| {
            let mut info = crosspaste_core::paste::ExtraInfo::new();
            info.insert("title".into(), serde_json::Value::from(t));
            info
        });
        PasteItem::Url(create::url(Vec::new(), url, extra_info))
    };
    let item = url_item(None);
    let id = f.insert(PasteData {
        paste_type: PasteType::URL.code,
        size: item.size(),
        hash: item.hash().to_owned(),
        paste_appear_item: Some(item),
        ..text_paste("")
    });
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();

    let first = url_item(Some("first"));
    assert!(
        f.dao
            .update_paste_appear_item_if_unchanged(&expected, &first, "first", 0)
            .unwrap()
    );
    let second = url_item(Some("second"));
    assert_eq!(first.hash(), second.hash());
    assert!(
        !f.dao
            .update_paste_appear_item_if_unchanged(&expected, &second, "second", 0)
            .unwrap()
    );
}

#[test]
fn raw_appear_item_cas_handles_normalized_null_and_blank_base_path_and_rejects_stale_snapshot() {
    let f = fixture();
    for base_path_json in [
        serde_json::json!(null),
        serde_json::json!(""),
        serde_json::json!("   "),
    ] {
        let raw_appear = serde_json::json!({
            "type": 4,
            "identifiers": "",
            "hash": "img-hash",
            "size": 100,
            "count": 1,
            "basePath": base_path_json,
            "fileInfoTreeMap": {
                "photo.png": {"type": "file", "size": 100, "hash": "img-hash"}
            },
            "relativePathList": ["app/2026-12-20/1/photo.png"]
        })
        .to_string();
        f.database
            .connection()
            .execute(
                "INSERT INTO PasteDataEntity (appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote)
                 VALUES ('app', 0, ?1, '[]', 4, NULL, 100, 'img-hash', 1000, 'photo.png', 1, 0)",
                rusqlite::params![raw_appear],
            )
            .unwrap();
        let id = f.database.connection().last_insert_rowid();

        let snapshot = f.dao.get_no_delete_paste_snapshot(id).unwrap().unwrap();
        let mut renamed = snapshot.paste.paste_appear_item.clone().unwrap();
        renamed.set_user_edit_name("Renamed Photo".into());
        assert!(
            f.dao
                .update_paste_appear_item_if_unchanged_raw(&snapshot, &renamed, "Renamed Photo", 0)
                .unwrap()
        );

        let updated = f.dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(
            updated
                .paste_appear_item
                .as_ref()
                .and_then(PasteItem::user_edit_name)
                .as_deref(),
            Some("Renamed Photo")
        );

        let mut second = updated.paste_appear_item.clone().unwrap();
        second.set_user_edit_name("Stale Rename".into());
        assert!(
            !f.dao
                .update_paste_appear_item_if_unchanged_raw(&snapshot, &second, "Stale Rename", 0)
                .unwrap()
        );
    }
}

#[test]
fn content_cas_rejects_a_stale_collection_when_item_and_hash_are_unchanged() {
    let f = fixture();
    let id = f.insert_text("original");
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    let item = expected.paste_appear_item.clone().unwrap();
    let update = |flavor: &str| {
        f.dao
            .update_paste_content(
                &expected,
                &item,
                &PasteCollection {
                    paste_items: vec![text_item(flavor)],
                },
                "original",
                0,
                &expected.hash,
            )
            .unwrap()
    };
    assert!(update("first flavor"));
    assert!(!update("second flavor"));
}

#[test]
fn guarded_updates_refuse_a_row_without_an_appear_item() {
    let f = fixture();
    let id = f.insert(PasteData {
        paste_appear_item: None,
        ..text_paste("")
    });
    let expected = f.dao.get_no_delete_paste_data(id).unwrap().unwrap();
    let item = text_item("x");
    assert!(
        !f.dao
            .update_paste_appear_item_if_unchanged(&expected, &item, "x", 0)
            .unwrap()
    );
    assert!(
        !f.dao
            .update_paste_content(
                &expected,
                &item,
                &PasteCollection::default(),
                "x",
                0,
                &expected.hash
            )
            .unwrap()
    );
}

// --- Marking rows deleted ---

#[test]
fn deleted_paste_ids_return_only_rows_in_deleted_state() {
    let f = fixture();
    let deleted = f.insert_text("gone");
    f.dao.mark_delete_paste_data(deleted).unwrap();
    f.insert_with_state("loaded", paste_state::LOADED);
    f.insert_with_state("loading", paste_state::LOADING);

    assert_eq!(f.dao.get_deleted_paste_ids().unwrap(), vec![deleted]);
}
