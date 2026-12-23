use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::{Result, params};

use super::super::test_support::text_paste;
use super::super::{DeleteReclaimCache, FileReceivePrepare, MARK_DELETE_BATCH_NUM};
use super::{fixture, pending_receives, remote_cursor, reserve_receive, task, terms};
use crate::database::immediate;
use crate::path::AppFileType;
use crate::task::{PasteTaskExtraInfo, SqlTaskDao, task_status, task_type};

#[test]
fn mark_delete_marks_the_row_and_queues_its_delete_task() {
    let f = fixture();
    let id = f.insert_text("hello world");
    assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_some());

    let task_ids = f.dao.mark_delete_paste_data(id).unwrap();

    assert_eq!(f.dao.get_no_delete_paste_data(id).unwrap(), None);
    let deleted = f.dao.get_delete_paste_data(id).unwrap().unwrap();
    assert_eq!(deleted.paste_state, paste_state::DELETED);
    let [task_id] = task_ids[..] else {
        panic!("one task expected: {task_ids:?}");
    };
    let task = task(&f, task_id);
    assert_eq!(task.paste_data_id, Some(id));
    assert_eq!(task.task_type, task_type::DELETE_PASTE_TASK);
    assert_eq!(task.status, task_status::PREPARING);
    assert_eq!(
        task.extra_info,
        r#"{"type":"base","executionHistories":[]}"#
    );
}

#[test]
fn mark_delete_settles_the_receive_the_row_landed_but_a_failed_receive_does_not() {
    let f = fixture();
    let deleted = f.insert_text("deleted by the user");
    let failed = f.insert_text("failed receive");
    reserve_receive(&f, "remote", 7, deleted);
    reserve_receive(&f, "remote", 9, failed);

    let task_ids = f.dao.mark_delete_failed_receive(failed).unwrap();
    let [task_id] = task_ids[..] else {
        panic!("one task expected: {task_ids:?}");
    };
    let task = task(&f, task_id);
    assert_eq!(task.paste_data_id, Some(failed));
    assert_eq!(task.task_type, task_type::DELETE_PASTE_TASK);
    assert_eq!(remote_cursor(&f, "remote"), None);
    assert_eq!(pending_receives(&f).len(), 2);

    f.dao.mark_delete_paste_data(deleted).unwrap();
    assert_eq!(remote_cursor(&f, "remote"), Some(7));
    assert_eq!(pending_receives(&f), [("remote".to_string(), 9)]);
    assert!(f.dao.get_delete_paste_data(failed).unwrap().is_some());
}

#[test]
fn settling_never_moves_a_remote_cursor_backwards() {
    let f = fixture();
    f.database
        .connection()
        .execute(
            "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES ('remote', 20)",
            [],
        )
        .unwrap();
    let id = f.insert_text("old receive");
    reserve_receive(&f, "remote", 5, id);

    f.dao.mark_delete_paste_data(id).unwrap();

    assert_eq!(remote_cursor(&f, "remote"), Some(20));
    assert!(pending_receives(&f).is_empty());
}

#[test]
fn cut_queues_a_delayed_delete() {
    let f = fixture();
    let id = f.insert_text("cut me");
    let before = now_epoch_millis();

    let task_ids = f.dao.cut_paste_data(id, 60_000).unwrap();

    assert!(f.dao.get_delete_paste_data(id).unwrap().is_some());
    let [task_id] = task_ids[..] else {
        panic!("one task expected: {task_ids:?}");
    };
    let task = task(&f, task_id);
    assert_eq!(task.paste_data_id, Some(id));
    assert_eq!(task.task_type, task_type::DELAYED_DELETE_PASTE_TASK);
    let PasteTaskExtraInfo::DelayedDelete(info) =
        PasteTaskExtraInfo::from_json(&task.extra_info).unwrap()
    else {
        panic!("delayed delete expected: {}", task.extra_info);
    };
    assert!(info.execute_after >= before + 60_000);
    assert!(info.execute_after <= now_epoch_millis() + 60_000);
}

#[test]
fn mark_all_except_tagged_spans_batches_and_keeps_tagged_rows() {
    let f = fixture();
    let ids: Vec<i64> = (0..MARK_DELETE_BATCH_NUM + 3)
        .map(|i| f.insert_text(&format!("paste {i}")))
        .collect();
    let tagged = ids[10];
    let tag = f.tags.create_paste_tag("keep", 0).unwrap();
    f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

    let task_ids = f.dao.mark_all_delete_except_tagged().unwrap();

    assert_eq!(task_ids.len(), ids.len() - 1);
    assert_eq!(f.dao.get_active_count().unwrap(), 1);
    assert!(f.dao.get_no_delete_paste_data(tagged).unwrap().is_some());
    let mut task_paste_ids: Vec<i64> = task_ids
        .iter()
        .map(|&t| task(&f, t).paste_data_id.unwrap())
        .collect();
    task_paste_ids.sort_unstable();
    let mut expected: Vec<i64> = ids.iter().copied().filter(|&id| id != tagged).collect();
    expected.sort_unstable();
    assert_eq!(task_paste_ids, expected);
}

#[test]
fn removing_a_peer_forgets_only_its_cursors_and_receipts() {
    let f = fixture();
    let local = f.insert_text("kept");
    reserve_receive(&f, "removed", 7, local);
    reserve_receive(&f, "other", 8, local);
    {
        let conn = f.database.connection();
        for peer in ["removed", "other"] {
            conn.execute(
                "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, 5)",
                [peer],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO PastePullCursorEntity(appInstanceId, maxCreateTime) VALUES (?, 5)",
                [peer],
            )
            .unwrap();
        }
    }

    f.dao.delete_remote_paste_cursors("removed").unwrap();

    assert_eq!(remote_cursor(&f, "removed"), None);
    assert_eq!(remote_cursor(&f, "other"), Some(5));
    assert_eq!(pending_receives(&f), [("other".to_string(), 8)]);
    let pull_cursors: Vec<String> = f
        .database
        .connection()
        .prepare("SELECT appInstanceId FROM PastePullCursorEntity")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap();
    assert_eq!(pull_cursors, ["other"]);
    assert!(f.dao.get_no_delete_paste_data(local).unwrap().is_some());
}

/// Clearing the history ends the downloads of the rows it deletes (Kotlin
/// `PastePullCursorManagerTest`, "clear history terminates pending downloads").
#[test]
fn mark_all_except_tagged_settles_the_receives_of_every_batch() {
    let f = fixture();
    let ids: Vec<i64> = (0..MARK_DELETE_BATCH_NUM + 3)
        .map(|i| f.insert_text(&format!("paste {i}")))
        .collect();
    // 53 rows take two batches; receives sit on the first and last rows inserted.
    reserve_receive(&f, "remote", 100, ids[0]);
    reserve_receive(&f, "remote", 300, ids[ids.len() - 1]);
    reserve_receive(&f, "other", 5, ids[1]);
    let tagged = ids[2];
    reserve_receive(&f, "remote", 400, tagged);
    let tag = f.tags.create_paste_tag("keep", 0).unwrap();
    f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

    f.dao.mark_all_delete_except_tagged().unwrap();

    assert_eq!(remote_cursor(&f, "remote"), Some(300));
    assert_eq!(remote_cursor(&f, "other"), Some(5));
    assert_eq!(pending_receives(&f), [("remote".to_string(), 400)]);
}

#[test]
fn cleanup_by_time_leaves_rows_that_are_still_loading() {
    let f = fixture();
    let loaded = f.insert_text("loaded");
    let loading = f.insert_with_state("loading", paste_state::LOADING);

    f.dao
        .mark_delete_by_clean_time(now_epoch_millis() + 1_000, None)
        .unwrap();

    assert_eq!(f.dao.get_no_delete_paste_data(loaded).unwrap(), None);
    assert!(f.dao.get_loading_paste_data(loading).unwrap().is_some());
}

#[test]
fn cleanup_by_time_respects_the_time_the_type_and_tags() {
    let f = fixture();
    let old = f.insert_at("old", 1_000);
    let new = f.insert_at("new", 3_000);
    let old_url = f.insert(PasteData {
        paste_type: PasteType::URL.code,
        create_time: 1_000,
        ..text_paste("old url")
    });
    let old_tagged = f.insert_at("old tagged", 1_000);
    let tag = f.tags.create_paste_tag("keep", 0).unwrap();
    f.tags.switch_pin_paste_tag(old_tagged, tag).unwrap();

    let task_ids = f
        .dao
        .mark_delete_by_clean_time(2_000, Some(PasteType::TEXT.code))
        .unwrap();
    assert_eq!(task_ids.len(), 1);
    assert_eq!(f.dao.get_no_delete_paste_data(old).unwrap(), None);
    for kept in [new, old_url, old_tagged] {
        assert!(f.dao.get_no_delete_paste_data(kept).unwrap().is_some());
    }

    f.dao.mark_delete_by_clean_time(2_000, None).unwrap();
    assert_eq!(f.dao.get_no_delete_paste_data(old_url).unwrap(), None);
    assert!(f.dao.get_no_delete_paste_data(new).unwrap().is_some());
}

// --- Deleting rows ---

#[test]
fn delete_removes_a_deleted_row_with_its_tag_links_and_search_entry() {
    let f = fixture();
    let id = f.insert_text("hello world");
    let tag = f.tags.create_paste_tag("kept", 0xFF0000).unwrap();
    f.tags.switch_pin_paste_tag(id, tag).unwrap();
    f.dao.mark_delete_paste_data(id).unwrap();

    f.dao.delete_paste_data(id).unwrap();

    assert!(f.tags.get_paste_tags(id).unwrap().is_empty());
    assert_eq!(f.dao.get_delete_paste_data(id).unwrap(), None);
    assert!(f.search(terms(&["hello"])).is_empty());
    let fts_rows: i64 = f
        .database
        .connection()
        .query_row("SELECT COUNT(*) FROM PasteDataEntityFts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fts_rows, 0);
}

#[test]
fn delete_leaves_a_row_not_marked_deleted() {
    let f = fixture();
    let id = f.insert_text("still listed");

    f.dao.delete_paste_data(id).unwrap();
    f.dao.delete_paste_data(id + 1).unwrap();

    assert!(f.dao.get_no_delete_paste_data(id).unwrap().is_some());
}

#[test]
fn delete_clears_the_files_in_managed_storage() {
    let f = fixture();
    let mut paste = text_paste("");
    let id = f.insert(paste.clone());
    paste.id = id;
    let relative_path = crate::path::create_paste_relative_path(&paste.paste_coordinate(), "a.png");
    let file = f.storage.path().join("images").join(&relative_path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    let tree = [(
        "a.png".to_string(),
        crosspaste_core::paste::FileInfoTree::File {
            size: 1,
            hash: "h".into(),
        },
    )]
    .into_iter()
    .collect();
    let item = PasteItem::Images(create::files(
        Vec::new(),
        None,
        vec![relative_path],
        tree,
        None,
    ));
    f.dao
        .update_file_path(&PasteData {
            paste_appear_item: Some(item),
            ..paste
        })
        .unwrap();
    f.dao.mark_delete_paste_data(id).unwrap();

    f.dao.delete_paste_data(id).unwrap();

    assert!(!file.exists());
    assert!(!file.parent().unwrap().exists());
}

// --- Stable (created_at_ms, id) cursor pagination & FTS tie-breaker ---

#[test]
fn pending_delayed_delete_deadlines_return_execute_after_only_when_latest_delete_task_is_delayed() {
    let f = fixture();
    let task_dao = SqlTaskDao::new(f.database.clone());
    let cut_id = f.insert_with_state("cut", paste_state::DELETED);
    let cancelled_then_deleted_id = f.insert_with_state("cancel-then-delete", paste_state::DELETED);
    let plain_deleted_id = f.insert_with_state("deleted", paste_state::DELETED);

    let deadline = now_epoch_millis() + 60_000;
    let delayed_extra =
        PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(deadline));
    let base_extra = PasteTaskExtraInfo::Base(Default::default());

    task_dao
        .create_task(
            Some(cut_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &delayed_extra,
        )
        .unwrap();

    task_dao
        .create_task(
            Some(cancelled_then_deleted_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &delayed_extra,
        )
        .unwrap();
    task_dao
        .create_task(
            Some(cancelled_then_deleted_id),
            task_type::DELETE_PASTE_TASK,
            &base_extra,
        )
        .unwrap();

    task_dao
        .create_task(
            Some(plain_deleted_id),
            task_type::DELETE_PASTE_TASK,
            &base_extra,
        )
        .unwrap();

    let deadlines = f
        .dao
        .get_pending_delayed_delete_deadlines(&[
            cut_id,
            cancelled_then_deleted_id,
            plain_deleted_id,
        ])
        .unwrap();

    assert_eq!(deadlines.len(), 1);
    assert_eq!(deadlines.get(&cut_id), Some(&deadline));
}

#[test]
fn discard_interrupted_receives_queues_orphaned_deleted_and_preserves_unexpired_cut_deadlines() {
    let f = fixture();
    let task_dao = SqlTaskDao::new(f.database.clone());
    let now = now_epoch_millis();

    // 1. Unexpired Cut whose DELAYED_DELETE_PASTE_TASK is still PREPARING -> kept, not duplicated.
    let active_cut_id = f.insert_with_state("active-cut", paste_state::DELETED);
    let active_cut_task = task_dao
        .create_task(
            Some(active_cut_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                now + 30_000,
            )),
        )
        .unwrap();

    // 2. Unexpired Cut whose DELAYED_DELETE_PASTE_TASK is FAILED (e.g., from legacy Kotlin) -> rescheduled.
    let failed_cut_id = f.insert_with_state("failed-cut", paste_state::DELETED);
    let failed_cut_task = task_dao
        .create_task(
            Some(failed_cut_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                now + 30_000,
            )),
        )
        .unwrap();
    task_dao.failure_task(failed_cut_task, false, None).unwrap();

    // 3. Expired Cut still in PREPARING -> superseded to SUCCESS and queued as DELETE_PASTE_TASK.
    let expired_cut_id = f.insert_with_state("expired-cut", paste_state::DELETED);
    let expired_cut_task = task_dao
        .create_task(
            Some(expired_cut_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::DelayedDelete(crate::task::DelayedDeleteExtraInfo::new(
                now - 1_000,
            )),
        )
        .unwrap();

    // 4. Orphaned DELETED row with no tasks at all -> queued as DELETE_PASTE_TASK (not deleted sync).
    let orphan_id = f.insert_with_state("orphan", paste_state::DELETED);

    // 5. Already-pending DELETE_PASTE_TASK -> kept without duplicating.
    let pending_delete_id = f.insert_text("pending-delete");
    f.dao.mark_delete_paste_data(pending_delete_id).unwrap();

    let rust_receives = f.dao.discard_interrupted_receives().unwrap();
    assert!(rust_receives.is_empty());

    // None of the DELETED rows were deleted synchronously during startup.
    for id in [
        active_cut_id,
        failed_cut_id,
        expired_cut_id,
        orphan_id,
        pending_delete_id,
    ] {
        assert!(
            f.dao.get_delete_paste_data(id).unwrap().is_some(),
            "startup sweep must not synchronously delete row {id}"
        );
    }

    // Pending DELETE_PASTE_TASKs: expired_cut_id, orphan_id, and pending_delete_id (1 each).
    let pending_deletes = task_dao.get_pending_delete_paste_tasks(50).unwrap();
    let mut pending_delete_ids: Vec<i64> = pending_deletes
        .iter()
        .filter_map(|t| t.paste_data_id)
        .collect();
    pending_delete_ids.sort();
    let mut expected_immediate = vec![expired_cut_id, orphan_id, pending_delete_id];
    expected_immediate.sort();
    assert_eq!(pending_delete_ids, expected_immediate);

    // Pending DELAYED_DELETE_PASTE_TASKs: active_cut_id (unchanged) + failed_cut_id (rescheduled).
    let pending_delayed = task_dao.get_preparing_delayed_delete_tasks().unwrap();
    assert_eq!(pending_delayed.len(), 2);
    assert_eq!(pending_delayed[0].task_id, active_cut_task);
    assert_eq!(pending_delayed[0].paste_data_id, Some(active_cut_id));
    assert_eq!(pending_delayed[1].paste_data_id, Some(failed_cut_id));
    assert_ne!(pending_delayed[1].task_id, failed_cut_task);
    let PasteTaskExtraInfo::DelayedDelete(rescheduled_info) =
        PasteTaskExtraInfo::from_json(&pending_delayed[1].extra_info).unwrap()
    else {
        panic!("expected DelayedDelete extra info");
    };
    let rescheduled_remaining = rescheduled_info.execute_after - now_epoch_millis();
    assert!(
        rescheduled_remaining > 0 && rescheduled_remaining <= 30_000,
        "expected rescheduled delay in (0, 30_000], got {rescheduled_remaining}"
    );

    // Expired delayed-delete task was marked SUCCESS so AppHost will not duplicate work.
    assert_eq!(
        task_dao.get_task(expired_cut_task).unwrap().unwrap().status,
        task_status::SUCCESS
    );
}

#[test]
fn reclaiming_legacy_deleted_receive_row_preserves_active_history_file_with_colliding_sender_path()
{
    let f = fixture();
    let task_dao = SqlTaskDao::new(f.database.clone());
    let day = 1_700_000_000_000_i64;
    let active_rel_path = crate::path::create_paste_relative_path(
        &crosspaste_core::paste::PasteCoordinate {
            id: 1,
            app_instance_id: "remote-device".into(),
            create_time: day,
        },
        "doc.pdf",
    );
    let active_file = f
        .dao
        .user_data_path_provider
        .resolve(crate::path::AppFileType::File)
        .join(&active_rel_path);
    std::fs::create_dir_all(active_file.parent().unwrap()).unwrap();
    std::fs::write(&active_file, b"keep-me").unwrap();

    let tree = [(
        "doc.pdf".into(),
        crosspaste_core::paste::FileInfoTree::File {
            size: 7,
            hash: "h-doc".into(),
        },
    )]
    .into_iter()
    .collect();
    let active_item = PasteItem::Files(crosspaste_core::paste::create::files(
        Vec::new(),
        None,
        vec![active_rel_path],
        tree,
        None,
    ));
    let active_id = f
        .dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "remote-device".into(),
                paste_appear_item: Some(active_item.clone()),
                paste_collection: PasteCollection::default(),
                paste_type: PasteType::FILE.code,
                size: 7,
                hash: active_item.hash().to_owned(),
                create_time: day,
                remote: true,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    assert_eq!(active_id, 1);

    // Simulate a pre-upgrade remote receive whose bind failed before updateFilePath and
    // exited while still in DELETED state, leaving the sender's colliding path persisted.
    let legacy_deleted_id = f
        .dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "remote-device".into(),
                paste_appear_item: Some(active_item.clone()),
                paste_collection: PasteCollection::default(),
                paste_type: PasteType::FILE.code,
                size: 7,
                hash: active_item.hash().to_owned(),
                create_time: day,
                remote: true,
                ..PasteData::default()
            },
            Some(paste_state::DELETED),
        )
        .unwrap();
    assert_eq!(legacy_deleted_id, 2);

    f.dao.discard_interrupted_receives().unwrap();

    let pending = task_dao.get_pending_delete_paste_tasks(10).unwrap();
    let queued_ids: Vec<i64> = pending.iter().filter_map(|t| t.paste_data_id).collect();
    assert_eq!(queued_ids, vec![legacy_deleted_id]);

    for id in queued_ids {
        f.dao.delete_paste_data(id).unwrap();
    }

    assert!(f.dao.get_deleted_paste_ids().unwrap().is_empty());
    assert!(
        f.dao
            .get_delete_paste_data(legacy_deleted_id)
            .unwrap()
            .is_none()
    );
    assert!(f.dao.get_loaded_paste_data(active_id).unwrap().is_some());
    assert!(
        active_file.exists(),
        "Active history file must not be deleted by legacy DELETED row sweep"
    );
    assert_eq!(std::fs::read(&active_file).unwrap(), b"keep-me");
}

#[test]
fn prepare_file_receive_inserts_placeholder_without_sender_paths_before_binding() {
    let f = fixture();
    // Register a trusted peer that is allowed to receive.
    f.database
        .connection()
        .execute(
            "INSERT INTO SyncRuntimeInfoEntity(
                 appInstanceId, appVersion, userName, deviceId, deviceName,
                 platformName, platformArch, platformBitMode, platformVersion,
                 hostInfo, port, connectState, allowSend, allowReceive, createTime, modifyTime
             ) VALUES (
                 'remote-device', '3.0.0', 'user', 'dev-1', 'Phone',
                 'Android', 'aarch64', 64, '15',
                 '[]', 13129, 1, 1, 1, 1, 1
             )",
            [],
        )
        .unwrap();
    // Capture the initial INSERT payload before update_file_path runs.
    f.database
        .connection()
        .execute_batch(
            "CREATE TABLE InsertCapture(appear TEXT, collection TEXT);
             CREATE TRIGGER capture_loading_insert AFTER INSERT ON PasteDataEntity
             WHEN NEW.pasteState = 0
             BEGIN
                 INSERT INTO InsertCapture(appear, collection)
                 VALUES (NEW.pasteAppearItem, NEW.pasteCollection);
             END;",
        )
        .unwrap();

    let tree = [(
        "doc.pdf".into(),
        crosspaste_core::paste::FileInfoTree::File {
            size: 128,
            hash: "h-doc".into(),
        },
    )]
    .into_iter()
    .collect();
    let sender_files = PasteItem::Files(crosspaste_core::paste::create::files(
        Vec::new(),
        None,
        vec!["remote-device/2026-12-08/1/doc.pdf".into()],
        tree,
        None,
    ));
    let mut remote_paste = PasteData {
        id: 1,
        app_instance_id: "remote-device".into(),
        paste_appear_item: Some(sender_files.clone()),
        paste_collection: PasteCollection::default(),
        paste_type: PasteType::FILE.code,
        size: 128,
        hash: sender_files.hash().to_owned(),
        create_time: 1_700_000_000_000,
        remote: true,
        ..PasteData::default()
    };

    let prepared = f.dao.prepare_file_push(&mut remote_paste).unwrap();
    assert!(matches!(prepared, FileReceivePrepare::Prepared { .. }));

    let (captured_appear, captured_collection): (Option<String>, String) = f
        .database
        .connection()
        .query_row("SELECT appear, collection FROM InsertCapture", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert!(
        captured_appear.is_none(),
        "Initial LOADING insert must not persist sender file paths"
    );
    assert!(
        PasteCollection::from_stored_json_tolerant(&captured_collection)
            .paste_items
            .is_empty(),
        "Initial LOADING insert must not persist collection items: {captured_collection}"
    );

    // Final committed row has the locally bound receive path.
    let stored = f
        .dao
        .get_loading_paste_data(remote_paste.id)
        .unwrap()
        .unwrap();
    let Some(PasteItem::Files(bound_files)) = stored.paste_appear_item else {
        panic!("expected bound FilesPasteItem");
    };
    assert_eq!(bound_files.relative_path_list.len(), 1);
    assert!(bound_files.relative_path_list[0].contains(".crosspaste-push"));
}

#[test]
fn reclaiming_owner_preserves_managed_file_referenced_by_unexpired_cut_and_reclaims_when_cut_expires()
 {
    let f = fixture();
    let task_dao = SqlTaskDao::new(f.database.clone());
    let day = 1_700_000_000_000_i64;

    // 1. Create file owner row (`id = 1`) with a managed file on disk.
    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 7,
        hash: "h-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = f
        .dao
        .create_paste_data(&owner, Some(paste_state::DELETED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel =
        crate::path::create_paste_relative_path(&owner.paste_coordinate(), "shared.pdf");
    let owner_file = f
        .dao
        .user_data_path_provider
        .resolve(crate::path::AppFileType::File)
        .join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"payload").unwrap();
    let tree = [(
        "shared.pdf".into(),
        crosspaste_core::paste::FileInfoTree::File {
            size: 7,
            hash: "h-owner".into(),
        },
    )]
    .into_iter()
    .collect();
    owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        tree,
        None,
    )));
    f.dao.update_file_path(&owner).unwrap();

    // 2. Create a reference copy (`id = 2`) pointing into owner's managed directory via `basePath`,
    //    then Cut it with a 60s deadline so it is in `DELETED` state with an unexpired Cut task.
    let ref_tree = [(
        "shared.pdf".into(),
        crosspaste_core::paste::FileInfoTree::File {
            size: 7,
            hash: "h-owner".into(),
        },
    )]
    .into_iter()
    .collect();
    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 7,
        hash: "h-ref".into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["shared.pdf".into()],
            ref_tree,
            None,
        ))),
        ..PasteData::default()
    };
    let ref_id = f
        .dao
        .create_paste_data(&ref_paste, Some(paste_state::LOADED))
        .unwrap();
    f.dao.cut_paste_data(ref_id, 60_000).unwrap();

    // 3. Startup reconciliation queues orphaned owner_id for immediate deletion while keeping ref_id deferred.
    f.dao.discard_interrupted_receives().unwrap();
    let pending = task_dao.get_pending_delete_paste_tasks(10).unwrap();
    assert_eq!(
        pending
            .iter()
            .filter_map(|t| t.paste_data_id)
            .collect::<Vec<_>>(),
        vec![owner_id]
    );

    // 4. Reclaim owner_id: owner row disappears, but shared managed file MUST survive for the unexpired Cut.
    f.dao.delete_paste_data(owner_id).unwrap();
    assert!(f.dao.get_delete_paste_data(owner_id).unwrap().is_none());
    assert!(
        owner_file.exists(),
        "managed file referenced by unexpired Cut must survive owner reclamation"
    );
    assert_eq!(std::fs::read(&owner_file).unwrap(), b"payload");

    // 5. Cancelling Cut restores ref_id with the file intact.
    assert!(
        task_dao
            .cancel_delayed_delete_and_restore_paste(ref_id)
            .unwrap()
    );
    assert!(f.dao.get_loaded_paste_data(ref_id).unwrap().is_some());
    assert!(owner_file.exists());

    // 6. Once ref_id itself is finally deleted (and owner is already gone), the shared file is reclaimed.
    f.dao.mark_delete_paste_data(ref_id).unwrap();
    f.dao.delete_paste_data(ref_id).unwrap();
    assert!(!owner_file.exists());
    assert!(!owner_dir.exists());
}

#[test]
fn deleting_reference_copy_preserves_file_owned_by_unexpired_cut_owner() {
    let f = fixture();
    let day = 1_700_000_000_000_i64;

    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 5,
        hash: "h-cut-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = f
        .dao
        .create_paste_data(&owner, Some(paste_state::LOADED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel = crate::path::create_paste_relative_path(&owner.paste_coordinate(), "owner.bin");
    let owner_file = f
        .dao
        .user_data_path_provider
        .resolve(crate::path::AppFileType::File)
        .join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"hello").unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        Default::default(),
        None,
    )));
    f.dao.update_file_path(&owner).unwrap();

    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 5,
        hash: "h-ref-copy".into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["owner.bin".into()],
            Default::default(),
            None,
        ))),
        ..PasteData::default()
    };
    let ref_id = f
        .dao
        .create_paste_data(&ref_paste, Some(paste_state::LOADED))
        .unwrap();

    // Cut the owner (unexpired), then immediately delete the reference copy.
    f.dao.cut_paste_data(owner_id, 60_000).unwrap();
    f.dao.mark_delete_paste_data(ref_id).unwrap();
    f.dao.delete_paste_data(ref_id).unwrap();

    assert!(
        owner_file.exists(),
        "file owned by an unexpired Cut row must not be deleted when a reference copy is deleted"
    );
}

#[test]
fn startup_reconciliation_uses_single_pass_plan_and_handles_over_one_thousand_deleted_rows() {
    let f = fixture();
    let task_dao = SqlTaskDao::new(f.database.clone());
    let now = now_epoch_millis();

    // Verify EXPLAIN QUERY PLAN performs a single reverse-PK scan of PasteTaskEntity with
    // primary-key lookup into PasteDataEntity and no temp B-tree sort.
    let plan_sql = format!(
        "EXPLAIN QUERY PLAN
         SELECT t.taskId, t.pasteDataId, t.taskType, t.status, t.extraInfo
         FROM PasteTaskEntity t
         CROSS JOIN PasteDataEntity p ON p.id = t.pasteDataId
         WHERE p.pasteState = {}
           AND t.taskType IN ({}, {})
         ORDER BY t.taskId DESC",
        paste_state::DELETED,
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let plan_lines: Vec<String> = {
        let conn = f.database.connection();
        let mut stmt = conn.prepare(&plan_sql).unwrap();
        stmt.query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    };
    let plan = plan_lines.join(" | ");
    assert!(
        plan.contains("SCAN t"),
        "expected outer scan on PasteTaskEntity t: {plan}"
    );
    assert!(
        plan.contains("SEARCH p USING INTEGER PRIMARY KEY"),
        "expected PK lookup on PasteDataEntity p: {plan}"
    );
    assert!(
        !plan.contains("TEMP B-TREE"),
        "startup reconciliation query should not require a temp B-tree sort: {plan}"
    );

    // Seed 1,200 DELETED rows (> 2x old 500-item chunk size):
    // - 600 already have PREPARING DELETE_PASTE_TASK (must not duplicate)
    // - 599 have no tasks (must each get 1 DELETE_PASTE_TASK)
    // - 1 has an expired PREPARING DELAYED_DELETE_PASTE_TASK (must be superseded by taskId PK)
    {
        let mut conn = f.database.connection();
        let tx = immediate(&mut conn).unwrap();
        let base_json = PasteTaskExtraInfo::Base(Default::default()).to_json();
        let expired_json = PasteTaskExtraInfo::DelayedDelete(
            crate::task::DelayedDeleteExtraInfo::new(now - 5_000),
        )
        .to_json();
        for i in 0..1_200_i64 {
            tx.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote)
                 VALUES ('local', 0, NULL, '[]', 0, NULL, 1, ?1, ?2, '', -1, 0)",
                params![format!("h-{i}"), now - i],
            )
            .unwrap();
            let paste_id = tx.last_insert_rowid();
            if i < 600 {
                tx.execute(
                    "INSERT INTO PasteTaskEntity(pasteDataId, taskType, status, createTime, modifyTime, extraInfo)
                     VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                    params![
                        paste_id,
                        task_type::DELETE_PASTE_TASK,
                        task_status::PREPARING,
                        now,
                        base_json,
                    ],
                )
                .unwrap();
            } else if i == 1_199 {
                tx.execute(
                    "INSERT INTO PasteTaskEntity(pasteDataId, taskType, status, createTime, modifyTime, extraInfo)
                     VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                    params![
                        paste_id,
                        task_type::DELAYED_DELETE_PASTE_TASK,
                        task_status::PREPARING,
                        now,
                        expired_json,
                    ],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    f.dao.discard_interrupted_receives().unwrap();

    let pending_deletes = task_dao.get_pending_delete_paste_tasks(2_000).unwrap();
    assert_eq!(pending_deletes.len(), 1_200);
    assert!(
        task_dao
            .get_preparing_delayed_delete_tasks()
            .unwrap()
            .is_empty(),
        "expired delayed delete task must be marked SUCCESS"
    );
}

#[test]
fn reclaim_cache_skips_unrelated_pastes_uses_pk_delta_scan_and_tracks_concurrent_cut_changes() {
    let f = fixture();
    let day = 1_700_000_000_000_i64;

    // Verify incremental delta query uses INTEGER PRIMARY KEY range lookup with no temp sort.
    let delta_plan_sql = format!(
        "EXPLAIN QUERY PLAN
         SELECT taskId, pasteDataId, taskType, status, extraInfo
         FROM PasteTaskEntity
         WHERE taskId > ?1
           AND taskType IN ({}, {})
         ORDER BY taskId ASC",
        task_type::DELETE_PASTE_TASK,
        task_type::DELAYED_DELETE_PASTE_TASK,
    );
    let delta_plan: String = f
        .database
        .connection()
        .query_row(&delta_plan_sql, [10_i64], |row| row.get(3))
        .unwrap();
    assert!(
        delta_plan.contains("USING INTEGER PRIMARY KEY"),
        "expected primary-key range search for reclaim cache delta: {delta_plan}"
    );
    assert!(
        !delta_plan.contains("TEMP B-TREE"),
        "reclaim cache delta should not require a temp B-tree: {delta_plan}"
    );

    // 1. Seed file owner + unexpired Cut reference copy pointing into owner's managed dir.
    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: "h-shared-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = f
        .dao
        .create_paste_data(&owner, Some(paste_state::DELETED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel =
        crate::path::create_paste_relative_path(&owner.paste_coordinate(), "shared.bin");
    let owner_file = f
        .dao
        .user_data_path_provider
        .resolve(crate::path::AppFileType::File)
        .join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"keep").unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(crosspaste_core::paste::create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        Default::default(),
        None,
    )));
    f.dao.update_file_path(&owner).unwrap();

    let make_ref = |hash: &str| PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: hash.into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["shared.bin".into()],
            Default::default(),
            None,
        ))),
        ..PasteData::default()
    };
    let cut_ref_id = f
        .dao
        .create_paste_data(&make_ref("h-cut-ref"), Some(paste_state::LOADED))
        .unwrap();
    f.dao.cut_paste_data(cut_ref_id, 60_000).unwrap();

    // 2. Delete 100 text rows and 50 external file reference rows with the cache:
    //    PasteTaskEntity must never even be scanned (`cache.initialized == false`).
    let external_dir = tempfile::tempdir().unwrap();
    let external_file = external_dir.path().join("external.bin");
    std::fs::write(&external_file, b"ext").unwrap();
    let mut cache = DeleteReclaimCache::new();
    for i in 0..100 {
        let tid = f.insert_with_state(&format!("txt-{i}"), paste_state::DELETED);
        f.dao.delete_paste_data_with_cache(tid, &mut cache).unwrap();
    }
    for i in 0..50 {
        let ext_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 3,
            hash: format!("h-ext-{i}"),
            create_time: day + i,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                Some(external_dir.path().to_string_lossy().into_owned()),
                vec!["external.bin".into()],
                Default::default(),
                None,
            ))),
            ..PasteData::default()
        };
        let eid = f
            .dao
            .create_paste_data(&ext_paste, Some(paste_state::DELETED))
            .unwrap();
        f.dao.delete_paste_data_with_cache(eid, &mut cache).unwrap();
    }
    assert!(external_file.exists(), "external file must stay intact");
    assert!(
        !cache.initialized,
        "plain text and external file reference deletions must not scan PasteTaskEntity"
    );

    // 3. Deleting the overlapping owner initializes the cache once and preserves the file.
    f.dao
        .delete_paste_data_with_cache(owner_id, &mut cache)
        .unwrap();
    assert!(cache.initialized);
    assert!(owner_file.exists());

    // 4. Add a new sibling Cut mid-drain and verify the incremental `taskId > max_task_id`
    //    delta discovers it; then supersede both Cuts with immediate deletes and verify the
    //    last sibling reclamation removes the shared file cleanly.
    let sibling_a = f
        .dao
        .create_paste_data(&make_ref("h-sib-a"), Some(paste_state::DELETED))
        .unwrap();
    let sibling_b = f
        .dao
        .create_paste_data(&make_ref("h-sib-b"), Some(paste_state::LOADED))
        .unwrap();
    f.dao.cut_paste_data(sibling_b, 60_000).unwrap();

    // Cancel/supersede original cut_ref_id with an immediate delete; sibling_b is still an
    // unexpired Cut, so deleting sibling_a + cut_ref_id must still preserve owner_file.
    f.dao.mark_delete_paste_data(cut_ref_id).unwrap();
    f.dao
        .delete_paste_data_with_cache(sibling_a, &mut cache)
        .unwrap();
    f.dao
        .delete_paste_data_with_cache(cut_ref_id, &mut cache)
        .unwrap();
    assert!(
        owner_file.exists(),
        "mid-drain Cut on sibling_b must be observed via incremental delta and keep owner_file"
    );

    // Once sibling_b itself is deleted, owner_file and owner_dir are reclaimed.
    f.dao.mark_delete_paste_data(sibling_b).unwrap();
    f.dao
        .delete_paste_data_with_cache(sibling_b, &mut cache)
        .unwrap();
    assert!(!owner_file.exists());
    assert!(!owner_dir.exists());
}

#[test]
fn deleting_rtf_paste_preserves_exported_temp_file_referenced_by_active_or_unexpired_cut_paste() {
    let f = fixture();
    let temp_root = f.dao.user_data_path_provider.resolve(AppFileType::Temp);
    std::fs::create_dir_all(&temp_root).unwrap();

    let make_rtf_with_temp = |body: &str, hash: &str| {
        let paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::RTF.code,
            paste_appear_item: Some(PasteItem::Rtf(crosspaste_core::paste::create::rtf(
                vec!["text/rtf".into()],
                body.into(),
                None,
            ))),
            size: body.len() as i64,
            hash: hash.into(),
            create_time: 1_700_000_000_000,
            ..PasteData::default()
        };
        let id = f
            .dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        let rtf_path = temp_root.join(format!("{id}.rtf"));
        std::fs::write(&rtf_path, body).unwrap();
        (id, rtf_path)
    };

    let make_temp_ref = |file_name: String, hash: &str| {
        let ref_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(crosspaste_core::paste::create::files(
                Vec::new(),
                Some(temp_root.to_string_lossy().into_owned()),
                vec![file_name],
                Default::default(),
                None,
            ))),
            size: 16,
            hash: hash.into(),
            create_time: 1_700_000_001_000,
            ..PasteData::default()
        };
        f.dao
            .create_paste_data(&ref_paste, Some(paste_state::LOADED))
            .unwrap()
    };

    // 1. Exported RTF temp file referenced by an active history file entry must survive.
    let (active_rtf_id, active_rtf_path) = make_rtf_with_temp(r"{\rtf1 active}", "h-rtf-active");
    let _active_ref_id = make_temp_ref(format!("{active_rtf_id}.rtf"), "h-ref-rtf-active");
    f.dao.mark_delete_paste_data(active_rtf_id).unwrap();
    f.dao.delete_paste_data(active_rtf_id).unwrap();
    assert!(
        active_rtf_path.exists(),
        "exported RTF temp file referenced by an active file entry must not be deleted"
    );

    // 2. Exported RTF temp file referenced by an unexpired Cut file entry must also survive.
    let (cut_rtf_id, cut_rtf_path) = make_rtf_with_temp(r"{\rtf1 cut}", "h-rtf-cut");
    let cut_ref_id = make_temp_ref(format!("{cut_rtf_id}.rtf"), "h-ref-rtf-cut");
    f.dao.cut_paste_data(cut_ref_id, 60_000).unwrap();
    f.dao.mark_delete_paste_data(cut_rtf_id).unwrap();
    f.dao.delete_paste_data(cut_rtf_id).unwrap();
    assert!(
        cut_rtf_path.exists(),
        "exported RTF temp file referenced by an unexpired Cut entry must not be deleted"
    );

    // 3. Unreferenced exported RTF temp file is still removed cleanly.
    let (unreferenced_rtf_id, unreferenced_rtf_path) =
        make_rtf_with_temp(r"{\rtf1 unref}", "h-rtf-unref");
    f.dao.mark_delete_paste_data(unreferenced_rtf_id).unwrap();
    f.dao.delete_paste_data(unreferenced_rtf_id).unwrap();
    assert!(
        !unreferenced_rtf_path.exists(),
        "unreferenced exported RTF temp file must still be deleted"
    );
}

#[test]
fn managed_file_reclaim_plan_separates_sql_planning_from_disk_execution() {
    let f = fixture();
    let day = 1_700_000_000_000_i64;

    // Seed a deleted owner paste with a managed file, and a deleted reference copy pointing at it.
    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: "h-plan-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = f
        .dao
        .create_paste_data(&owner, Some(paste_state::DELETED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel =
        crate::path::create_paste_relative_path(&owner.paste_coordinate(), "artifact.bin");
    let owner_file = f
        .dao
        .user_data_path_provider
        .resolve(AppFileType::File)
        .join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"data").unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        Default::default(),
        None,
    )));
    f.dao.update_file_path(&owner).unwrap();

    // Remove the owner row from SQLite while leaving its file on disk, simulating an earlier
    // owner deletion that preserved the file for a reference copy.
    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: "h-plan-ref".into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["artifact.bin".into()],
            Default::default(),
            None,
        ))),
        ..PasteData::default()
    };
    let ref_id = f
        .dao
        .create_paste_data(&ref_paste, Some(paste_state::LOADED))
        .unwrap();
    f.dao.delete_paste_data(owner_id).unwrap();
    assert!(owner_file.exists(), "active ref must protect owner file");

    // Mark the reference deleted and plan reclamation without mutating disk or SQLite rows.
    f.dao.mark_delete_paste_data(ref_id).unwrap();
    let deleted_ref = f.dao.get_delete_paste_data(ref_id).unwrap().unwrap();
    let plan = f
        .dao
        .plan_managed_file_reclaim(&deleted_ref, None)
        .unwrap()
        .unwrap();
    assert!(plan.protected_paths.is_empty());
    assert_eq!(plan.orphan_reclaims.len(), 1);
    assert_eq!(plan.orphan_reclaims[0].ref_path, owner_file);
    assert_eq!(plan.orphan_reclaims[0].owner_dir, owner_dir);
    assert!(
        owner_file.exists(),
        "planning phase must not touch the filesystem"
    );

    // Executing the plan performs disk cleanup without deleting the SQLite row.
    plan.execute(&deleted_ref, f.dao.user_data_path_provider());
    assert!(!owner_file.exists());
    assert!(!owner_dir.exists());
    assert!(
        f.dao.get_delete_paste_data(ref_id).unwrap().is_some(),
        "plan execution must remain decoupled from SQLite row deletion"
    );
}

#[test]
fn plan_cancel_execute_interleaving_preserves_file_while_cut_is_preparing() {
    for use_cache in [false, true] {
        let f = fixture();
        let task_dao = SqlTaskDao::new(f.database.clone());
        let day = 1_700_000_000_000_i64;

        // 1. Seed owner paste + managed file and a reference copy pointing into owner's directory.
        let mut owner = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 7,
            hash: "h-cut-race-owner".into(),
            create_time: day,
            ..PasteData::default()
        };
        let owner_id = f
            .dao
            .create_paste_data(&owner, Some(paste_state::LOADED))
            .unwrap();
        owner.id = owner_id;
        let owner_rel =
            crate::path::create_paste_relative_path(&owner.paste_coordinate(), "important.bin");
        let owner_file = f
            .dao
            .user_data_path_provider
            .resolve(AppFileType::File)
            .join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(&owner_file, b"precious").unwrap();
        owner.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            Default::default(),
            None,
        )));
        f.dao.update_file_path(&owner).unwrap();

        let make_ref = |hash: &str, offset: i64| PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 7,
            hash: hash.into(),
            create_time: day + offset,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(owner_dir.to_string_lossy().into_owned()),
                vec!["important.bin".into()],
                Default::default(),
                None,
            ))),
            ..PasteData::default()
        };
        let ref_a = f
            .dao
            .create_paste_data(
                &make_ref("h-cut-race-ref-a", 1_000),
                Some(paste_state::LOADED),
            )
            .unwrap();
        let ref_b = f
            .dao
            .create_paste_data(
                &make_ref("h-cut-race-ref-b", 2_000),
                Some(paste_state::LOADED),
            )
            .unwrap();

        // 2. Cut owner with an already-elapsed deadline (`delay_millis = -1_000`), leaving its
        //    delayed-delete task in `PREPARING` so `cancel_delayed_delete_and_restore_paste`
        //    can still succeed (mirroring a user undo racing past `execute_after`).
        let owner_cut_tasks = f.dao.cut_paste_data(owner_id, -1_000).unwrap();
        assert_eq!(owner_cut_tasks.len(), 1);

        // Mark ref_a deleted and plan its reclamation BEFORE undo runs.
        f.dao.mark_delete_paste_data(ref_a).unwrap();
        let deleted_ref_a = f.dao.get_delete_paste_data(ref_a).unwrap().unwrap();
        let mut cache = DeleteReclaimCache::new();
        let plan_a = f
            .dao
            .plan_managed_file_reclaim(&deleted_ref_a, use_cache.then_some(&mut cache))
            .unwrap()
            .unwrap();
        assert!(
            plan_a.orphan_reclaims.is_empty(),
            "owner with PREPARING delayed-delete task must not be scheduled for orphan reclaim (use_cache={use_cache})"
        );

        // User cancels the Cut between planning and plan execution.
        assert!(
            task_dao
                .cancel_delayed_delete_and_restore_paste(owner_id)
                .unwrap(),
            "PREPARING cut task must still cancel and restore owner to LOADED"
        );
        assert!(f.dao.get_loaded_paste_data(owner_id).unwrap().is_some());

        // Executing the precomputed plan must leave the restored owner's file intact.
        plan_a.execute(&deleted_ref_a, f.dao.user_data_path_provider());
        assert!(
            owner_file.exists(),
            "restored LOADED owner's managed file must survive plan execution (use_cache={use_cache})"
        );
        f.dao.delete_paste_data(ref_a).unwrap();
        assert!(owner_file.exists());

        // 3. Symmetric direction: Cut ref_b with an already-elapsed `PREPARING` task, mark owner
        //    deleted, plan owner reclamation, then undo ref_b before executing owner's plan.
        let ref_b_cut_tasks = f.dao.cut_paste_data(ref_b, -1_000).unwrap();
        assert_eq!(ref_b_cut_tasks.len(), 1);
        f.dao.mark_delete_paste_data(owner_id).unwrap();
        let deleted_owner = f.dao.get_delete_paste_data(owner_id).unwrap().unwrap();
        let owner_plan = f
            .dao
            .plan_managed_file_reclaim(&deleted_owner, use_cache.then_some(&mut cache))
            .unwrap()
            .unwrap();
        assert!(
            !owner_plan.protected_paths.is_empty(),
            "PREPARING delayed-delete reference copy must keep owner file protected (use_cache={use_cache})"
        );
        assert!(
            task_dao
                .cancel_delayed_delete_and_restore_paste(ref_b)
                .unwrap()
        );
        owner_plan.execute(&deleted_owner, f.dao.user_data_path_provider());
        assert!(
            owner_file.exists(),
            "restored LOADED reference copy's target file must survive owner reclamation (use_cache={use_cache})"
        );

        // 4. Re-cut owner (already-elapsed), observe it via cache, then claim it in-place to
        //    `EXECUTING`: once claimed, undo fails and both cached and uncached plans reclaim it.
        f.dao
            .update_paste_state(owner_id, paste_state::LOADED)
            .unwrap();
        let claimed_task_id = f.dao.cut_paste_data(owner_id, -1_000).unwrap()[0];
        f.dao.mark_delete_paste_data(ref_b).unwrap();
        let deleted_ref_b = f.dao.get_delete_paste_data(ref_b).unwrap().unwrap();

        // Prime cache while still `PREPARING`.
        let pre_claim_plan = f
            .dao
            .plan_managed_file_reclaim(&deleted_ref_b, use_cache.then_some(&mut cache))
            .unwrap()
            .unwrap();
        assert!(pre_claim_plan.orphan_reclaims.is_empty());

        // Claim delayed delete in-place (`PREPARING -> EXECUTING`).
        assert!(
            task_dao
                .claim_delayed_delete_task(claimed_task_id, owner_id)
                .unwrap()
        );
        assert!(
            !task_dao
                .cancel_delayed_delete_and_restore_paste(owner_id)
                .unwrap(),
            "claimed EXECUTING cut task can no longer be cancelled"
        );

        let post_claim_plan = f
            .dao
            .plan_managed_file_reclaim(&deleted_ref_b, use_cache.then_some(&mut cache))
            .unwrap()
            .unwrap();
        assert_eq!(
            post_claim_plan.orphan_reclaims.len(),
            1,
            "expired EXECUTING cut owner must be reclaimable once no longer cancellable (use_cache={use_cache})"
        );
        post_claim_plan.execute(&deleted_ref_b, f.dao.user_data_path_provider());
        assert!(!owner_file.exists());
        assert!(!owner_dir.exists());
    }
}

#[cfg(unix)]
#[test]
fn plan_managed_file_reclaim_preserves_symlinked_alias_paths_outside_db_lock() {
    let f = fixture();
    let day = 1_700_000_000_000_i64;

    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: "h-symlink-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = f
        .dao
        .create_paste_data(&owner, Some(paste_state::DELETED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel =
        crate::path::create_paste_relative_path(&owner.paste_coordinate(), "aliased.bin");
    let owner_file = f
        .dao
        .user_data_path_provider
        .resolve(AppFileType::File)
        .join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"link").unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        Default::default(),
        None,
    )));
    f.dao.update_file_path(&owner).unwrap();

    // Create a symlink alias pointing to `owner_dir` so both `provider.contains` and
    // `extract_managed_owner_paste_dir` must resolve through canonicalization.
    let alias_root = tempfile::tempdir().unwrap();
    let alias_dir = alias_root.path().join("owner-alias");
    std::os::unix::fs::symlink(&owner_dir, &alias_dir).unwrap();

    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 4,
        hash: "h-symlink-ref".into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(alias_dir.to_string_lossy().into_owned()),
            vec!["aliased.bin".into()],
            Default::default(),
            None,
        ))),
        ..PasteData::default()
    };
    let ref_id = f
        .dao
        .create_paste_data(&ref_paste, Some(paste_state::LOADED))
        .unwrap();

    // Deleting owner must preserve `owner_file` via the symlinked reference.
    f.dao.delete_paste_data(owner_id).unwrap();
    assert!(
        owner_file.exists(),
        "symlinked alias reference must protect managed owner file"
    );

    // Deleting the symlinked reference once owner is gone must reclaim `owner_file` without
    // removing the caller's external symlink alias itself.
    f.dao.mark_delete_paste_data(ref_id).unwrap();
    f.dao.delete_paste_data(ref_id).unwrap();
    assert!(!owner_file.exists());
    assert!(alias_dir.symlink_metadata().is_ok());
}

#[test]
fn reclaim_plan_retries_and_protects_reference_created_during_off_lock_resolution() {
    for use_cache in [false, true] {
        let f = fixture();
        let day = 1_700_000_000_000_i64;

        let mut owner = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 6,
            hash: "h-concurrent-ref-owner".into(),
            create_time: day,
            ..PasteData::default()
        };
        let owner_id = f
            .dao
            .create_paste_data(&owner, Some(paste_state::DELETED))
            .unwrap();
        owner.id = owner_id;
        let owner_rel =
            crate::path::create_paste_relative_path(&owner.paste_coordinate(), "report.pdf");
        let owner_file = f
            .dao
            .user_data_path_provider
            .resolve(AppFileType::File)
            .join(&owner_rel);
        let owner_dir = owner_file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(&owner_file, b"report").unwrap();
        owner.paste_appear_item = Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![owner_rel],
            Default::default(),
            None,
        )));
        f.dao.update_file_path(&owner).unwrap();

        // Seed an unrelated external file reference so the resolved-row cache is exercised across
        // the retry.
        let external_dir = tempfile::tempdir().unwrap();
        let external_file = external_dir.path().join("other.txt");
        std::fs::write(&external_file, b"ext").unwrap();
        let external_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            size: 3,
            hash: "h-external".into(),
            create_time: day + 500,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(external_dir.path().to_string_lossy().into_owned()),
                vec!["other.txt".into()],
                Default::default(),
                None,
            ))),
            ..PasteData::default()
        };
        f.dao
            .create_paste_data(&external_paste, Some(paste_state::LOADED))
            .unwrap();

        let deleted_owner = f.dao.get_delete_paste_data(owner_id).unwrap().unwrap();
        let mut cache = DeleteReclaimCache::new();
        let mut attempts = 0usize;
        let mut inserted_ref_id = None;

        // Simulate a user copying `owner_file` from the file manager right after the DB snapshot
        // lock is released and while off-lock path canonicalization is running.
        let plan = f
            .dao
            .plan_managed_file_reclaim_with_hook(
                &deleted_owner,
                use_cache.then_some(&mut cache),
                |attempt| {
                    attempts += 1;
                    if attempt == 0 {
                        let ref_paste = PasteData {
                            app_instance_id: "local".into(),
                            paste_type: PasteType::FILE.code,
                            size: 6,
                            hash: "h-concurrent-ref".into(),
                            create_time: day + 1_000,
                            paste_appear_item: Some(PasteItem::Files(create::files(
                                Vec::new(),
                                Some(owner_dir.to_string_lossy().into_owned()),
                                vec!["report.pdf".into()],
                                Default::default(),
                                None,
                            ))),
                            ..PasteData::default()
                        };
                        inserted_ref_id = Some(
                            f.dao
                                .create_paste_data(&ref_paste, Some(paste_state::LOADED))
                                .unwrap(),
                        );
                    }
                },
            )
            .unwrap()
            .expect("reclaim planning should converge on retry");

        assert_eq!(
            attempts, 2,
            "revision mismatch during off-lock resolution must trigger a retry (use_cache={use_cache})"
        );
        assert!(
            plan.protected_paths.contains(&owner_file),
            "re-planned protected_paths must include newly created reference (use_cache={use_cache})"
        );

        plan.execute(&deleted_owner, f.dao.user_data_path_provider());
        assert!(
            owner_file.exists(),
            "target file of concurrently added LOADED reference must survive owner reclamation (use_cache={use_cache})"
        );
        assert!(
            f.dao
                .get_loaded_paste_data(inserted_ref_id.unwrap())
                .unwrap()
                .is_some()
        );

        // Also verify that if the deleted row itself is restored to LOADED during off-lock
        // resolution, retry detects it and returns `None` instead of executing reclamation.
        let mut restored_attempts = 0usize;
        let restored_plan = f
            .dao
            .plan_managed_file_reclaim_with_hook(
                &deleted_owner,
                use_cache.then_some(&mut cache),
                |attempt| {
                    restored_attempts += 1;
                    if attempt == 0 {
                        f.dao
                            .update_paste_state(owner_id, paste_state::LOADED)
                            .unwrap();
                    }
                },
            )
            .unwrap();
        assert_eq!(restored_attempts, 1);
        assert!(
            restored_plan.is_none(),
            "reclaim planning must abort when the target paste is restored before retry (use_cache={use_cache})"
        );
    }
}

#[test]
fn delete_paste_data_waits_for_in_flight_reference_write_before_reclaiming() {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use crate::Database;
    use crate::paste::SqlPasteDao;
    use crate::path::UserDataPathProvider;

    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join(crate::DB_NAME);
    let database = Arc::new(Database::open(&db_path).unwrap());
    let storage = Arc::new(UserDataPathProvider::new(temp.path().join("storage")));
    let app_info = crosspaste_core::app_info::AppInfo {
        app_instance_id: "local".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = Arc::new(SqlPasteDao::new(
        app_info,
        database.clone(),
        storage.clone(),
    ));
    let day = 1_700_000_000_000_i64;

    let mut owner = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 6,
        hash: "h-inflight-owner".into(),
        create_time: day,
        ..PasteData::default()
    };
    let owner_id = dao
        .create_paste_data(&owner, Some(paste_state::DELETED))
        .unwrap();
    owner.id = owner_id;
    let owner_rel =
        crate::path::create_paste_relative_path(&owner.paste_coordinate(), "report.pdf");
    let owner_file = storage.resolve(AppFileType::File).join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&owner_dir).unwrap();
    std::fs::write(&owner_file, b"report").unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        Default::default(),
        None,
    )));
    dao.update_file_path(&owner).unwrap();

    // Start a write transaction inserting a new LOADED reference to `owner_file` and pause it
    // right before COMMIT so the read pool still sees the pre-commit snapshot.
    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 6,
        hash: "h-inflight-ref".into(),
        create_time: day + 1_000,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["report.pdf".into()],
            Default::default(),
            None,
        ))),
        ..PasteData::default()
    };
    let mut writer = database.write_connection();
    let tx = immediate(&mut writer).unwrap();
    let ref_id =
        crate::paste::paste_dao::insert_paste_data(&tx, &ref_paste, paste_state::LOADED).unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let dao_bg = dao.clone();
    let reclaim_thread = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let result = dao_bg.delete_paste_data(owner_id);
        done_tx.send(result).unwrap();
    });

    started_rx.recv().unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "reclamation must wait for the in-flight reference write before finalizing its plan"
    );
    assert!(
        owner_file.exists(),
        "managed file must not be deleted while an in-flight reference write is uncommitted"
    );

    tx.commit().unwrap();
    drop(writer);

    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reclamation should finish after the in-flight write commits")
        .unwrap();
    reclaim_thread.join().unwrap();

    assert!(
        owner_file.exists(),
        "managed file referenced by the newly committed row must be preserved"
    );
    assert!(dao.get_loaded_paste_data(ref_id).unwrap().is_some());
    assert!(dao.get_delete_paste_data(owner_id).unwrap().is_none());
}
