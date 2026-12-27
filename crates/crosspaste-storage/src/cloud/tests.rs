use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::paste::{PasteData, PasteType, create, paste_state};
use indexmap::IndexSet;

use super::*;
use crate::Database;
use crate::paste::SqlPasteDao;
use crate::path::UserDataPathProvider;

fn make_paste_dao(database: Arc<Database>) -> SqlPasteDao {
    SqlPasteDao::new(
        AppInfo {
            app_instance_id: "mac-local".into(),
            app_version: "3.0.0".into(),
            app_revision: "rev".into(),
            user_name: "tester".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        database,
        Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-cloud-dao-test-unused"),
        )),
    )
}

#[test]
fn cloud_account_device_dao_replace_preserves_allow_receive_and_prunes_removed() {
    let db = Arc::new(Database::open_in_memory().unwrap());
    let dao = SqlCloudAccountDeviceDao::new(db);

    let mac = CloudAccountDeviceRecord {
        account_id: "acc-1".into(),
        app_instance_id: "mac-1".into(),
        device_id: "dev-mac".into(),
        device_name: "MacBook Pro".into(),
        platform: "macos".into(),
        last_seen_at: 1_000,
        is_current: true,
        is_owner: true,
        allow_receive: true,
        updated_at: 1_000,
    };
    let phone = CloudAccountDeviceRecord {
        account_id: "acc-1".into(),
        app_instance_id: "phone-1".into(),
        device_id: "dev-phone".into(),
        device_name: "Pixel".into(),
        platform: "android".into(),
        last_seen_at: 2_000,
        is_current: false,
        is_owner: false,
        allow_receive: true,
        updated_at: 1_000,
    };
    dao.replace_devices_for_account("acc-1", &[mac.clone(), phone.clone()], 1_500)
        .unwrap();

    // User mutes receiving from phone-1 locally.
    assert!(
        dao.update_allow_receive("acc-1", "phone-1", false, 1_600)
            .unwrap()
    );
    assert!(!dao.get("acc-1", "phone-1").unwrap().unwrap().allow_receive);

    // Server refresh renames phone-1, drops mac-1, adds win-1: phone-1 keeps allow_receive = false.
    let phone_renamed = CloudAccountDeviceRecord {
        device_name: "Pixel 9".into(),
        last_seen_at: 3_000,
        allow_receive: true,
        ..phone
    };
    let win = CloudAccountDeviceRecord {
        account_id: "acc-1".into(),
        app_instance_id: "win-1".into(),
        device_id: "dev-win".into(),
        device_name: "Work PC".into(),
        platform: "windows".into(),
        last_seen_at: 2_500,
        is_current: false,
        is_owner: false,
        allow_receive: true,
        updated_at: 2_500,
    };
    dao.replace_devices_for_account("acc-1", &[phone_renamed, win], 3_100)
        .unwrap();

    assert_eq!(dao.get("acc-1", "mac-1").unwrap(), None);
    let stored_phone = dao.get("acc-1", "phone-1").unwrap().unwrap();
    assert_eq!(stored_phone.device_name, "Pixel 9");
    assert!(!stored_phone.allow_receive);
    assert_eq!(stored_phone.updated_at, 3_100);

    let list = dao.list_by_account("acc-1").unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].app_instance_id, "phone-1");
    assert_eq!(list[1].app_instance_id, "win-1");

    assert_eq!(
        dao.find_any_by_app_instance_id("win-1")
            .unwrap()
            .unwrap()
            .device_id,
        "dev-win"
    );

    dao.delete_by_device_id("acc-1", "dev-win").unwrap();
    assert_eq!(dao.list_by_account("acc-1").unwrap().len(), 1);
    dao.delete_by_account("acc-1").unwrap();
    assert!(dao.list_by_account("acc-1").unwrap().is_empty());
}

#[test]
fn cloud_outbox_dao_coalesces_target_scopes_guards_delete_and_versions_in_flight() {
    let db = Arc::new(Database::open_in_memory().unwrap());
    let dao = SqlCloudOutboxDao::new(db);

    // 1. Initial UPSERT with IncludeDevices.
    let e1 = dao
        .enqueue(&CloudOutboxEnqueue {
            account_id: "acc-1",
            paste_uuid: "uuid-1",
            local_paste_id: Some(10),
            operation: CloudOutboxOperation::Upsert,
            target_scope: CloudTargetScope::include_devices(["dev-a"]),
            next_attempt_at: 100,
            now: 100,
            replace_target_scope: false,
        })
        .unwrap();
    assert_eq!(e1.version, 0);
    assert_eq!(e1.status, CloudOutboxStatus::Pending);

    // 2. PATCH_MANIFEST coalesces onto UPSERT, merges scope, and bumps version.
    let e2 = dao
        .enqueue(&CloudOutboxEnqueue {
            account_id: "acc-1",
            paste_uuid: "uuid-1",
            local_paste_id: None,
            operation: CloudOutboxOperation::PatchManifest,
            target_scope: CloudTargetScope::exclude_platforms(["macos"]),
            next_attempt_at: 120,
            now: 120,
            replace_target_scope: false,
        })
        .unwrap();
    assert_eq!(e2.id, e1.id);
    assert_eq!(e2.operation, CloudOutboxOperation::Upsert);
    assert_eq!(e2.local_paste_id, Some(10));
    assert_eq!(e2.version, 1);
    assert_eq!(
        e2.target_scope,
        CloudTargetScope::ExcludePlatforms {
            platforms: IndexSet::from(["macos".to_owned()]),
            include_device_ids: IndexSet::from(["dev-a".to_owned()]),
        }
    );

    // 3. Claim IN_FLIGHT -> version becomes 2.
    assert_eq!(dao.list_due("acc-1", 119, 10).unwrap().len(), 0);
    assert_eq!(dao.list_due("acc-1", 120, 10).unwrap().len(), 1);
    let claimed = dao.mark_in_flight(e2.id, 130).unwrap().unwrap();
    assert_eq!(claimed.status, CloudOutboxStatus::InFlight);
    assert_eq!(claimed.version, 2);
    assert!(dao.mark_in_flight(e2.id, 131).unwrap().is_none());

    // 4. Retry with exponential backoff increments attempt_count & version.
    assert!(
        !dao.mark_retry(e2.id, 1, 1, 500, Some("stale"), 140)
            .unwrap()
    );
    assert!(
        dao.mark_retry(e2.id, 2, 1, 500, Some("network timeout"), 140)
            .unwrap()
    );
    let retried = dao.get_by_id(e2.id).unwrap().unwrap();
    assert_eq!(retried.status, CloudOutboxStatus::Pending);
    assert_eq!(retried.attempt_count, 1);
    assert_eq!(retried.next_attempt_at, 500);
    assert_eq!(retried.last_error.as_deref(), Some("network timeout"));
    assert_eq!(retried.version, 3);

    // 5. Claim again, then a concurrent DELETE supersedes it: stale worker cannot complete it!
    let claimed2 = dao.mark_in_flight(e2.id, 510).unwrap().unwrap();
    assert_eq!(claimed2.version, 4);

    let del = dao
        .enqueue(&CloudOutboxEnqueue {
            account_id: "acc-1",
            paste_uuid: "uuid-1",
            local_paste_id: Some(10),
            operation: CloudOutboxOperation::Delete,
            target_scope: CloudTargetScope::All,
            next_attempt_at: 0,
            now: 520,
            replace_target_scope: true,
        })
        .unwrap();
    assert_eq!(del.operation, CloudOutboxOperation::Delete);
    assert_eq!(del.local_paste_id, None);
    assert_eq!(del.attempt_count, 0);
    assert_eq!(del.status, CloudOutboxStatus::Pending);
    assert_eq!(del.version, 5);

    // Stale worker finishing old IN_FLIGHT upload cannot delete or fail the newer DELETE row.
    assert!(!dao.complete_in_flight(e2.id, claimed2.version).unwrap());
    assert!(
        !dao.mark_failed(e2.id, claimed2.version, 2, Some("err"), 525)
            .unwrap()
    );

    // Anti-resurrection guard: late UPSERT cannot overwrite queued DELETE.
    let kept_del = dao
        .enqueue(&CloudOutboxEnqueue {
            account_id: "acc-1",
            paste_uuid: "uuid-1",
            local_paste_id: Some(10),
            operation: CloudOutboxOperation::Upsert,
            target_scope: CloudTargetScope::All,
            next_attempt_at: 0,
            now: 530,
            replace_target_scope: false,
        })
        .unwrap();
    assert_eq!(kept_del.operation, CloudOutboxOperation::Delete);
    assert_eq!(kept_del.version, 5);

    // Claim DELETE, test reset_in_flight_to_pending on crash recovery, then claim & complete.
    let del_flight = dao.mark_in_flight(del.id, 540).unwrap().unwrap();
    assert_eq!(del_flight.version, 6);
    assert_eq!(dao.reset_in_flight_to_pending("acc-1", 550).unwrap(), 1);
    let del_flight2 = dao.mark_in_flight(del.id, 560).unwrap().unwrap();
    assert_eq!(del_flight2.version, 8);
    assert!(dao.complete_in_flight(del.id, del_flight2.version).unwrap());
    assert_eq!(dao.get("acc-1", "uuid-1").unwrap(), None);
}

#[test]
fn cloud_pending_fallback_tombstone_and_sync_state_daos_enforce_invariants() {
    let db = Arc::new(Database::open_in_memory().unwrap());
    let fallbacks = SqlCloudPendingFallbackDao::new(db.clone());
    let tombstones = SqlCloudTombstoneDao::new(db.clone());
    let sync_state = SqlCloudSyncStateDao::new(db);

    // PendingFallback: monotonic seq prevents stale seq overwrite.
    let fb_v2 = CloudPendingFallback {
        account_id: "acc-1".into(),
        paste_uuid: "uuid-fb".into(),
        local_paste_id: Some(77),
        cloud_item_id: "uuid-fb".into(),
        seq: 20,
        key_id: "key-1".into(),
        origin_app_instance_id: "phone-1".into(),
        manifest_json: r#"{"v":2}"#.into(),
        blobs_json: "[]".into(),
        created_at: 1_000,
        updated_at: 1_000,
    };
    fallbacks.upsert(&fb_v2).unwrap();
    let fb_stale = CloudPendingFallback {
        seq: 10,
        manifest_json: r#"{"v":1}"#.into(),
        ..fb_v2.clone()
    };
    let kept = fallbacks.upsert(&fb_stale).unwrap();
    assert_eq!(kept.seq, 20);
    assert_eq!(kept.manifest_json, r#"{"v":2}"#);
    assert_eq!(fallbacks.list_by_local_paste_id(77).unwrap().len(), 1);
    assert_eq!(fallbacks.delete_older_than("acc-1", 2_000).unwrap(), 1);
    assert!(fallbacks.list_by_account("acc-1").unwrap().is_empty());

    // Tombstones: account-isolated, MAX(deletedAt), 30-day pruning.
    tombstones.upsert("acc-1", "u1", 1_000).unwrap();
    tombstones.upsert("acc-1", "u1", 500).unwrap();
    assert_eq!(
        tombstones.get("acc-1", "u1").unwrap().unwrap().deleted_at,
        1_000
    );
    tombstones.upsert("acc-1", "u1", 2_000).unwrap();
    assert_eq!(
        tombstones.get("acc-1", "u1").unwrap().unwrap().deleted_at,
        2_000
    );
    assert!(tombstones.exists("acc-1", "u1").unwrap());
    assert!(!tombstones.exists("acc-2", "u1").unwrap());

    tombstones.upsert("acc-1", "u-old", 100).unwrap();
    tombstones.upsert("acc-2", "u-old", 100).unwrap();
    assert_eq!(tombstones.count_by_account("acc-1").unwrap(), 2);
    assert_eq!(tombstones.prune_older_than("acc-1", 1_000).unwrap(), 1);
    assert_eq!(tombstones.count_by_account("acc-1").unwrap(), 1);
    assert_eq!(tombstones.count_by_account("acc-2").unwrap(), 1);
    assert_eq!(tombstones.prune_all_older_than(1_000).unwrap(), 1);
    assert_eq!(tombstones.count_by_account("acc-2").unwrap(), 0);

    // SyncState: monotonic lastSeq + independent quota/key updates.
    let s1 = sync_state.advance_last_seq("acc-1", 42, 10_000).unwrap();
    assert_eq!(s1.last_seq, 42);
    assert_eq!(s1.plan, CLOUD_PLAN_NONE);
    let s2 = sync_state.advance_last_seq("acc-1", 15, 11_000).unwrap();
    assert_eq!(s2.last_seq, 42);
    assert_eq!(s2.last_sync_at, 11_000);

    let s3 = sync_state
        .update_quota_and_plan(
            "acc-1",
            "cloud_yearly",
            Some(99_999),
            1024,
            5_000_000,
            12_000,
        )
        .unwrap();
    assert_eq!(s3.last_seq, 42);
    assert_eq!(s3.plan, "cloud_yearly");
    assert_eq!(s3.entitlement_ends_at, Some(99_999));
    assert_eq!(s3.used_bytes, 1024);
    assert_eq!(s3.quota_bytes, 5_000_000);

    let s4 = sync_state
        .update_active_key_id("acc-1", Some("ck_01"), 13_000)
        .unwrap();
    assert_eq!(s4.active_key_id.as_deref(), Some("ck_01"));
    assert_eq!(s4.plan, "cloud_yearly");
}

#[test]
fn cloud_sync_store_transactional_flows_and_paste_uuid_queries() {
    let db = Arc::new(Database::open_in_memory().unwrap());
    let paste_dao = make_paste_dao(db.clone());
    let store = SqlCloudSyncStore::new(db);

    // Create a local paste with canonical UUID v7 and a legacy LAN paste with legacy: prefix.
    let canonical_uuid = PasteData::generate_paste_uuid();
    let item = create::text(vec!["text/plain".into()], "cloud sync".into(), None);
    let local_id = paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "mac-local".into(),
                paste_type: PasteType::TEXT.code,
                size: item.size,
                hash: item.hash.clone(),
                paste_appear_item: Some(crosspaste_core::paste::PasteItem::Text(item.clone())),
                create_time: 10_000,
                paste_state: paste_state::LOADED,
                paste_uuid: canonical_uuid.clone(),
                ..PasteData::default()
            },
            None,
        )
        .unwrap();

    assert_eq!(
        paste_dao
            .get_active_paste_id_by_uuid(&canonical_uuid)
            .unwrap(),
        Some(local_id)
    );
    assert_eq!(
        paste_dao
            .get_loaded_paste_data_by_uuid(&canonical_uuid)
            .unwrap()
            .unwrap()
            .id,
        local_id
    );

    // L3 legacy backfill lookup matches only legacy:-prefixed rows.
    let legacy_uuid = PasteData::generate_legacy_lan_paste_uuid();
    let legacy_id = paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "legacy-peer".into(),
                paste_type: PasteType::TEXT.code,
                size: item.size,
                hash: item.hash.clone(),
                paste_appear_item: Some(crosspaste_core::paste::PasteItem::Text(item)),
                create_time: 20_000,
                paste_state: paste_state::LOADED,
                remote: true,
                paste_uuid: legacy_uuid,
                ..PasteData::default()
            },
            None,
        )
        .unwrap();
    let matched = paste_dao
        .find_recent_legacy_paste_by_origin_hash_type(
            "legacy-peer",
            &paste_dao
                .get_loaded_paste_data(legacy_id)
                .unwrap()
                .unwrap()
                .hash,
            PasteType::TEXT.code,
            15_000,
        )
        .unwrap()
        .unwrap();
    assert_eq!(matched.id, legacy_id);

    let backfilled_uuid = PasteData::generate_paste_uuid();
    assert!(
        paste_dao
            .update_paste_uuid(legacy_id, &backfilled_uuid)
            .unwrap()
    );
    assert_eq!(
        paste_dao
            .find_recent_legacy_paste_by_origin_hash_type(
                "legacy-peer",
                &matched.hash,
                PasteType::TEXT.code,
                15_000,
            )
            .unwrap(),
        None
    );

    // Save pending fallback + advance seq atomically.
    let (fb, state) = store
        .save_pending_fallback_and_advance_seq(
            &CloudPendingFallback {
                account_id: "acc-1".into(),
                paste_uuid: canonical_uuid.clone(),
                local_paste_id: Some(local_id),
                cloud_item_id: canonical_uuid.clone(),
                seq: 5,
                key_id: "ck_1".into(),
                origin_app_instance_id: "phone-1".into(),
                manifest_json: "{}".into(),
                blobs_json: "[]".into(),
                created_at: 30_000,
                updated_at: 30_000,
            },
            30_000,
        )
        .unwrap();
    assert_eq!(fb.seq, 5);
    assert_eq!(state.last_seq, 5);

    // Apply remote tombstone atomically: records tombstone, soft-deletes paste, clears fallback, advances seq.
    let outcome = store
        .apply_remote_tombstone_and_advance_seq("acc-1", &canonical_uuid, 9, 31_000)
        .unwrap();
    assert_eq!(outcome.deleted_local_paste_id, Some(local_id));
    assert_eq!(outcome.queued_delete_tasks.len(), 1);
    assert_eq!(outcome.sync_state.last_seq, 9);
    assert!(store.tombstones().exists("acc-1", &canonical_uuid).unwrap());
    assert_eq!(
        store
            .pending_fallbacks()
            .get("acc-1", &canonical_uuid)
            .unwrap(),
        None
    );
    assert_eq!(paste_dao.get_no_delete_paste_data(local_id).unwrap(), None);
    assert!(paste_dao.get_delete_paste_data(local_id).unwrap().is_some());

    // Local delete tombstone + outbox DELETE in one transaction.
    let del_entry = store
        .record_local_delete_tombstone_and_enqueue("acc-1", &backfilled_uuid, 32_000)
        .unwrap();
    assert_eq!(del_entry.operation, CloudOutboxOperation::Delete);
    assert!(
        store
            .tombstones()
            .exists("acc-1", &backfilled_uuid)
            .unwrap()
    );

    // Clear account data wipes cloud tables without removing PasteDataEntity history.
    store.clear_account_data("acc-1").unwrap();
    assert!(store.outbox().list_by_account("acc-1").unwrap().is_empty());
    assert_eq!(store.tombstones().count_by_account("acc-1").unwrap(), 0);
    assert_eq!(store.sync_state().get("acc-1").unwrap(), None);
    assert!(
        paste_dao
            .get_loaded_paste_data(legacy_id)
            .unwrap()
            .is_some()
    );

    // Inserting a colliding active pasteUuid synthesizes a distinct UUID instead of failing on
    // IdxPasteDataUuid, while re-inserting after soft-deletion retains the original UUID.
    let reused = PasteData {
        app_instance_id: "mac-local".into(),
        paste_type: PasteType::TEXT.code,
        size: 3,
        hash: "h-reuse".into(),
        paste_state: paste_state::LOADED,
        paste_uuid: backfilled_uuid.clone(),
        ..PasteData::default()
    };
    let dup_id = paste_dao.create_paste_data(&reused, None).unwrap();
    let dup_row = paste_dao.get_loaded_paste_data(dup_id).unwrap().unwrap();
    assert_ne!(dup_row.paste_uuid, backfilled_uuid);
    assert!(PasteData::is_valid_uuid_v7(&dup_row.paste_uuid));

    // Soft-deleted row's UUID (`canonical_uuid`) can be cleanly reclaimed by a fresh active insert.
    let reclaimed = PasteData {
        paste_uuid: canonical_uuid.clone(),
        ..reused
    };
    let reclaimed_id = paste_dao.create_paste_data(&reclaimed, None).unwrap();
    assert_eq!(
        paste_dao
            .get_loaded_paste_data(reclaimed_id)
            .unwrap()
            .unwrap()
            .paste_uuid,
        canonical_uuid
    );
}

#[test]
fn duplicate_delivery_preserves_original_paste_uuid_for_tombstone_and_dedup() {
    use crosspaste_core::time::now_epoch_millis;

    use crate::paste::{LivePasteReceipt, SqlPasteTagDao};

    let db = Arc::new(Database::open_in_memory().unwrap());
    let store = SqlCloudSyncStore::new(db.clone());
    let paste_dao = make_paste_dao(db.clone());
    let tag_dao = SqlPasteTagDao::new(db.clone());

    for peer in ["phone", "tablet"] {
        db.write_connection()
            .execute(
                "INSERT INTO SyncRuntimeInfoEntity(
                     appInstanceId, appVersion, userName, deviceId, deviceName,
                     platformName, platformArch, platformBitMode, platformVersion,
                     hostInfo, port, connectState, allowSend, allowReceive, createTime, modifyTime
                 ) VALUES (
                     ?1, '3.0.0', 'user', ?1, ?1,
                     'Android', 'aarch64', 64, '15',
                     '[]', 13129, 1, 1, 1, 1, 1
                 )",
                [peer],
            )
            .unwrap();
    }

    let now = now_epoch_millis();
    let original_uuid = PasteData::generate_paste_uuid();
    let mut delivery = PasteData {
        id: 10,
        app_instance_id: "phone".into(),
        paste_type: PasteType::TEXT.code,
        size: 12,
        hash: "h-shared-direct-relay".into(),
        create_time: now,
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: original_uuid.clone(),
        ..PasteData::default()
    };

    // 1. Dual-peer duplicate live delivery (direct + relay): surviving row retains original UUID
    //    so a cloud tombstone for `original_uuid` deletes it cleanly.
    let first_id = match paste_dao.receive_live_paste(&delivery, true).unwrap() {
        LivePasteReceipt::Accepted { local_id: Some(id) } => id,
        other => panic!("expected first delivery accepted, got {other:?}"),
    };
    assert_eq!(
        paste_dao
            .get_active_paste_id_by_uuid(&original_uuid)
            .unwrap(),
        Some(first_id)
    );

    delivery.app_instance_id = "tablet".into();
    delivery.id = 20;
    let second_id = match paste_dao.receive_live_paste(&delivery, true).unwrap() {
        LivePasteReceipt::Accepted { local_id: Some(id) } => id,
        other => panic!("expected duplicate delivery accepted, got {other:?}"),
    };
    assert_ne!(second_id, first_id);
    assert!(paste_dao.get_delete_paste_data(first_id).unwrap().is_some());
    assert_eq!(
        paste_dao
            .get_active_paste_id_by_uuid(&original_uuid)
            .unwrap(),
        Some(second_id)
    );
    assert_eq!(
        paste_dao
            .get_loaded_paste_data(second_id)
            .unwrap()
            .unwrap()
            .paste_uuid,
        original_uuid
    );

    let outcome = store
        .apply_remote_tombstone_and_advance_seq("acc-1", &original_uuid, 1, now + 100)
        .unwrap();
    assert_eq!(outcome.deleted_local_paste_id, Some(second_id));
    assert_eq!(paste_dao.get_paste_data_list(10).unwrap().len(), 0);
    assert_eq!(
        paste_dao
            .get_active_paste_id_by_uuid(&original_uuid)
            .unwrap(),
        None
    );

    // 2. Pull followed by live duplicate preserves original UUID on the replacement row.
    let pull_uuid = PasteData::generate_paste_uuid();
    let pulled = PasteData {
        id: 30,
        app_instance_id: "phone".into(),
        paste_type: PasteType::TEXT.code,
        size: 16,
        hash: "h-pull-plus-live".into(),
        create_time: now,
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: pull_uuid.clone(),
        ..PasteData::default()
    };
    assert_eq!(
        paste_dao.reserve_pull_receipts("phone", &[30]).unwrap(),
        vec![30]
    );
    let pulled_id = paste_dao
        .complete_pull_receipt(&pulled, true)
        .unwrap()
        .unwrap();
    let live_id = match paste_dao.receive_live_paste(&pulled, true).unwrap() {
        LivePasteReceipt::Accepted { local_id: Some(id) } => id,
        other => panic!("expected live replacement accepted, got {other:?}"),
    };
    assert_ne!(live_id, pulled_id);
    assert_eq!(
        paste_dao.get_active_paste_id_by_uuid(&pull_uuid).unwrap(),
        Some(live_id)
    );

    // 3. Duplicate file push (`prepare_file_push` -> `complete_file_push`) transfers original UUID
    //    when the older same-hash row is retired on completion.
    let file_uuid = PasteData::generate_paste_uuid();
    let mut file_paste = PasteData {
        id: 40,
        app_instance_id: "phone".into(),
        paste_type: PasteType::FILE.code,
        size: 128,
        hash: "h-dup-file".into(),
        create_time: now,
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: file_uuid.clone(),
        ..PasteData::default()
    };
    let existing_file_id = paste_dao.create_paste_data(&file_paste, None).unwrap();
    file_paste.app_instance_id = "tablet".into();
    file_paste.id = 41;
    let prepared = paste_dao.prepare_file_push(&mut file_paste).unwrap();
    assert!(matches!(
        prepared,
        crate::paste::FileReceivePrepare::Prepared { .. }
    ));
    assert!(paste_dao.complete_file_push(&file_paste, Some(41)).unwrap());
    assert!(
        paste_dao
            .get_delete_paste_data(existing_file_id)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        paste_dao.get_active_paste_id_by_uuid(&file_uuid).unwrap(),
        Some(file_paste.id)
    );

    // 4. When an existing active row is tagged (not retired by same-hash dedup), it retains the
    //    original UUID while the new row gets a distinct UUID without failing uniqueness.
    let tagged_uuid = PasteData::generate_paste_uuid();
    let mut tagged_paste = PasteData {
        id: 50,
        app_instance_id: "phone".into(),
        paste_type: PasteType::TEXT.code,
        size: 8,
        hash: "h-tagged".into(),
        create_time: now,
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: tagged_uuid.clone(),
        ..PasteData::default()
    };
    let tagged_id = match paste_dao.receive_live_paste(&tagged_paste, true).unwrap() {
        LivePasteReceipt::Accepted { local_id: Some(id) } => id,
        other => panic!("expected tagged delivery accepted, got {other:?}"),
    };
    let tag_id = tag_dao.create_paste_tag("pinned", 0).unwrap();
    tag_dao.switch_pin_paste_tag(tagged_id, tag_id).unwrap();

    tagged_paste.id = 51;
    let second_tagged_id = match paste_dao.receive_live_paste(&tagged_paste, true).unwrap() {
        LivePasteReceipt::Accepted { local_id: Some(id) } => id,
        other => panic!("expected second delivery accepted, got {other:?}"),
    };
    assert_eq!(
        paste_dao.get_active_paste_id_by_uuid(&tagged_uuid).unwrap(),
        Some(tagged_id)
    );
    assert_ne!(
        paste_dao
            .get_loaded_paste_data(second_tagged_id)
            .unwrap()
            .unwrap()
            .paste_uuid,
        tagged_uuid
    );
}
