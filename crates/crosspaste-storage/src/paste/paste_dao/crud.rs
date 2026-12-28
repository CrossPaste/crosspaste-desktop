//! Core paste CRUD, state-filtered lookups, optimistic CAS content/metadata updates,
//! and local same-hash deduplication / release transitions.

use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, PasteType, paste_state};
use crosspaste_core::time::now_epoch_millis;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::{
    DAY_MILLIS, SqlPasteDao, insert_paste_data, mark_deleted_and_queue_delete_tasks,
    paste_data_from_row, raw_paste_snapshot_from_row, update_file_path,
};
use crate::database::immediate;
use crate::paste::in_list;

/// A paste row paired with the exact raw `pasteAppearItem` and `pasteCollection` column texts
/// read from SQLite, so optimistic CAS updates match legacy rows whose JSON normalizes upon
/// re-serialization (for example, string-encoded `extraInfo`).
#[derive(Debug, Clone)]
pub struct RawPasteSnapshot {
    pub paste: PasteData,
    pub raw_appear_item: Option<String>,
    pub raw_collection: String,
}

impl SqlPasteDao {
    /// Inserts the row and returns its id. `paste_state` overrides the paste's own state. The
    /// search text is made from the source app and the appear item.
    pub fn create_paste_data(
        &self,
        paste_data: &PasteData,
        paste_state: Option<i32>,
    ) -> Result<i64> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let id = insert_paste_data(
            &tx,
            paste_data,
            paste_state.unwrap_or(paste_data.paste_state),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Kotlin `updateFilePath`: rewrites the items (and so the search text) of a row whose
    /// files moved, by id.
    pub fn update_file_path(&self, paste_data: &PasteData) -> Result<()> {
        update_file_path(&self.database.write_connection(), paste_data, false).map(|_| ())
    }

    /// Replaces the appear item and the collection of a loaded row in one guarded statement.
    /// `expected_hash` is the content hash the editor started from; `expected_paste_data`
    /// holds the stored values read before the edit, so a write that raced the read is
    /// refused too. `false` on any conflict, a deleted or loading row, or a row without an
    /// appear item.
    pub fn update_paste_content(
        &self,
        expected_paste_data: &PasteData,
        paste_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        let Some(expected_item) = &expected_paste_data.paste_appear_item else {
            return Ok(false);
        };
        let mut stamped_item = paste_item.clone();
        // Editing a remote-origin paste on the receiver forks it onto a fresh local `pasteUuid`
        // (and clears any sender `contentRevision`) while recording the original `(appInstanceId,
        // pasteUuid, maxRevision)` watermark in `RemotePasteRevisionEntity` inside the same
        // transaction so stale cross-channel deliveries cannot re-insert superseded versions, while
        // strictly newer sender revisions arrive cleanly without clobbering the local edit.
        let next_paste_uuid = if expected_paste_data.remote {
            stamped_item.clear_content_revision();
            PasteData::generate_paste_uuid()
        } else {
            let next_revision = expected_item
                .content_revision()
                .max(paste_item.content_revision())
                .saturating_add(1);
            stamped_item.set_content_revision(next_revision);
            expected_paste_data.paste_uuid.clone()
        };
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let changed = tx.execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash,
    pasteUuid = :pasteUuid
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem AND
    pasteCollection = :expectedPasteCollection",
            rusqlite::named_params! {
                ":pasteAppearItem": stamped_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": stamped_item.hash(),
                ":pasteUuid": next_paste_uuid,
                ":id": expected_paste_data.id,
                ":expectedHash": expected_hash,
                ":expectedPasteAppearItem": expected_item.to_stored_json(),
                ":expectedPasteCollection": expected_paste_data.paste_collection.to_stored_json(),
            },
        )?;
        if changed > 0 && expected_paste_data.remote {
            record_forked_remote_revision_in_tx(
                &tx,
                &expected_paste_data.app_instance_id,
                &expected_paste_data.paste_uuid,
                expected_item.content_revision(),
                now_epoch_millis(),
            )?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Like [`Self::update_paste_content`], but compares against the exact raw `pasteAppearItem`
    /// and `pasteCollection` column texts captured when reading [`RawPasteSnapshot`]. This keeps
    /// CAS working on legacy rows whose JSON representation changes when re-serialized (such as
    /// string-encoded `extraInfo`).
    pub fn update_paste_content_raw(
        &self,
        snapshot: &RawPasteSnapshot,
        paste_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        self.update_paste_content_raw_json(
            snapshot,
            paste_item,
            &paste_collection.to_stored_json(),
            paste_search_content,
            added_size,
            expected_hash,
        )
    }

    /// Like [`Self::update_paste_content_raw`], but writes a caller-built raw `pasteCollection`
    /// JSON array string so callers can preserve unknown/undecodable companion entries verbatim.
    pub fn update_paste_content_raw_json(
        &self,
        snapshot: &RawPasteSnapshot,
        paste_item: &PasteItem,
        paste_collection_json: &str,
        paste_search_content: &str,
        added_size: i64,
        expected_hash: &str,
    ) -> Result<bool> {
        let Some(expected_raw_appear) = snapshot.raw_appear_item.as_deref() else {
            return Ok(false);
        };
        let mut stamped_item = paste_item.clone();
        let next_paste_uuid = if snapshot.paste.remote {
            stamped_item.clear_content_revision();
            PasteData::generate_paste_uuid()
        } else {
            let next_revision = snapshot
                .paste
                .content_revision()
                .max(paste_item.content_revision())
                .saturating_add(1);
            stamped_item.set_content_revision(next_revision);
            snapshot.paste.paste_uuid.clone()
        };
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let changed = tx.execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash,
    pasteUuid = :pasteUuid
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem AND
    pasteCollection = :expectedPasteCollection",
            rusqlite::named_params! {
                ":pasteAppearItem": stamped_item.to_stored_json(),
                ":pasteCollection": paste_collection_json,
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": stamped_item.hash(),
                ":pasteUuid": next_paste_uuid,
                ":id": snapshot.paste.id,
                ":expectedHash": expected_hash,
                ":expectedPasteAppearItem": expected_raw_appear,
                ":expectedPasteCollection": snapshot.raw_collection.as_str(),
            },
        )?;
        if changed > 0 && snapshot.paste.remote {
            record_forked_remote_revision_in_tx(
                &tx,
                &snapshot.paste.app_instance_id,
                &snapshot.paste.paste_uuid,
                snapshot.paste.content_revision(),
                now_epoch_millis(),
            )?;
        }
        tx.commit()?;
        if changed > 0 {
            self.notify_paste_changed();
        }
        Ok(changed > 0)
    }

    /// Returns the highest sender `contentRevision` recorded in `RemotePasteRevisionEntity` when
    /// an earlier synced row for `(app_instance_id, paste_uuid)` was forked by a local edit.
    pub fn get_forked_remote_max_revision(
        &self,
        app_instance_id: &str,
        paste_uuid: &str,
    ) -> Result<Option<u64>> {
        let conn = self.database.read_connection()?;
        get_forked_remote_max_revision_in_tx(&conn, app_instance_id, paste_uuid)
    }

    /// Replaces the appear item of a loaded row only while the stored item is still exactly
    /// the one in `expected_paste_data`: stricter than a hash check, since metadata such as a
    /// title or name is not part of every item hash.
    pub fn update_paste_appear_item_if_unchanged(
        &self,
        expected_paste_data: &PasteData,
        paste_item: &PasteItem,
        paste_search_content: &str,
        added_size: i64,
    ) -> Result<bool> {
        let Some(expected_item) = &expected_paste_data.paste_appear_item else {
            return Ok(false);
        };
        let changed = self.database.write_connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_item.to_stored_json(),
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": paste_item.hash(),
                ":id": expected_paste_data.id,
                ":expectedHash": expected_paste_data.hash,
                ":expectedPasteAppearItem": expected_item.to_stored_json(),
            },
        )?;
        Ok(changed > 0)
    }

    /// Like [`Self::update_paste_appear_item_if_unchanged`], but compares against the exact raw
    /// `pasteAppearItem` column text captured in [`RawPasteSnapshot`]. Keeps CAS working on rows
    /// whose stored JSON normalizes upon re-serialization (for example, explicit `null` or blank
    /// `basePath`, or legacy string-encoded `extraInfo`).
    pub fn update_paste_appear_item_if_unchanged_raw(
        &self,
        snapshot: &RawPasteSnapshot,
        paste_item: &PasteItem,
        paste_search_content: &str,
        added_size: i64,
    ) -> Result<bool> {
        let Some(expected_raw_appear) = snapshot.raw_appear_item.as_deref() else {
            return Ok(false);
        };
        let changed = self.database.write_connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteSearchContent = :pasteSearchContent,
    size = size + :addedSize,
    hash = :hash
WHERE id = :id AND
    pasteState = 1 AND
    hash = :expectedHash AND
    pasteAppearItem = :expectedPasteAppearItem",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_item.to_stored_json(),
                ":pasteSearchContent": paste_search_content,
                ":addedSize": added_size,
                ":hash": paste_item.hash(),
                ":id": snapshot.paste.id,
                ":expectedHash": snapshot.paste.hash,
                ":expectedPasteAppearItem": expected_raw_appear,
            },
        )?;
        Ok(changed > 0)
    }

    /// Kotlin `updateCreateTime`: moves the row to now, so it lists first.
    /// Relocates coordinate-derived auxiliary directories (OpenGraph previews and external-receive
    /// ownership records, never managed files/images) so lookups and subsequent deletion stay
    /// aligned with the updated `createTime`.
    ///
    /// Queries only scalar metadata under the SQLite connection lock (fetching `pasteAppearItem`
    /// only for URL or remote FILE/IMAGE rows, never `pasteCollection`) and decodes JSON after
    /// releasing the DB lock so large local file-tree pastes incur zero JSON decode overhead.
    pub fn update_create_time(&self, id: i64) -> Result<()> {
        let new_create_time = now_epoch_millis();
        let meta = {
            let conn = self.database.write_connection();
            let row: Option<(String, i64, i32, bool, Option<String>)> = conn
                .query_row(
                    "SELECT appInstanceId, createTime, pasteType, remote,
                        CASE
                            WHEN pasteType = ?1 OR (remote != 0 AND pasteType IN (?2, ?3))
                            THEN pasteAppearItem
                            ELSE NULL
                        END
                     FROM PasteDataEntity WHERE id = ?4",
                    params![
                        PasteType::URL.code,
                        PasteType::FILE.code,
                        PasteType::IMAGE.code,
                        id
                    ],
                    |row| {
                        let remote_int: i64 = row.get(3)?;
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            remote_int != 0,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?;
            let changed = conn.execute(
                "UPDATE PasteDataEntity\nSET createTime = ?\nWHERE id = ?",
                params![new_create_time, id],
            )?;
            if changed > 0 { row } else { None }
        };
        if let Some((app_instance_id, old_create_time, _paste_type, remote, Some(appear_json))) =
            meta
            && let Some(appear_item) = PasteItem::from_stored_json(&appear_json)
        {
            crate::paste::files::relocate_paste_auxiliary_dirs(
                id,
                &app_instance_id,
                old_create_time,
                remote,
                &appear_item,
                new_create_time,
                &self.user_data_path_provider,
            );
        }
        Ok(())
    }

    pub fn update_paste_state(&self, id: i64, paste_state: i32) -> Result<()> {
        self.database.write_connection().execute(
            "UPDATE PasteDataEntity\nSET pasteState = ?\nWHERE id = ?",
            params![paste_state, id],
        )?;
        Ok(())
    }

    /// Kotlin `updatePasteDataToLoaded` (`PasteReleaseService.writeLoadedRow`): a locally
    /// collected row gets its final items and becomes loaded. `false` when no row has this id.
    #[allow(clippy::too_many_arguments)]
    pub fn update_paste_data_to_loaded(
        &self,
        id: i64,
        paste_appear_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_type: i32,
        paste_search_content: &str,
        size: i64,
        hash: &str,
    ) -> Result<bool> {
        let changed = self.database.write_connection().execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteState = 1,
    pasteType = :pasteType,
    pasteSearchContent = :pasteSearchContent,
    size = :size,
    hash = :hash
WHERE id = :id",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_appear_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteType": paste_type,
                ":pasteSearchContent": paste_search_content,
                ":size": size,
                ":hash": hash,
                ":id": id,
            },
        )?;
        Ok(changed > 0)
    }

    /// Kotlin `getNoDeletePasteData`: a loading or loaded row.
    pub fn get_no_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING, paste_state::LOADED])
    }

    /// Reads a non-deleted row together with its exact stored `pasteAppearItem` and
    /// `pasteCollection` column texts for raw-JSON CAS updates.
    pub fn get_no_delete_paste_snapshot(&self, id: i64) -> Result<Option<RawPasteSnapshot>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState IN (?2, ?3)",
                rusqlite::params![id, paste_state::LOADING, paste_state::LOADED],
                raw_paste_snapshot_from_row,
            )
            .optional()
    }

    pub fn get_loading_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADING])
    }

    /// Kotlin `getLoadedPasteDataBlock`.
    pub fn get_loaded_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::LOADED])
    }

    /// A row marked deleted and not yet removed.
    pub fn get_delete_paste_data(&self, id: i64) -> Result<Option<PasteData>> {
        self.get_paste_data(id, &[paste_state::DELETED])
    }

    /// Looks up a non-deleted (`LOADING` or `LOADED`) paste by its stable `pasteUuid`.
    pub fn get_no_delete_paste_data_by_uuid(&self, paste_uuid: &str) -> Result<Option<PasteData>> {
        self.get_paste_data_by_uuid(paste_uuid, &[paste_state::LOADING, paste_state::LOADED])
    }

    /// Looks up a `LOADED` paste by its stable `pasteUuid`.
    pub fn get_loaded_paste_data_by_uuid(&self, paste_uuid: &str) -> Result<Option<PasteData>> {
        self.get_paste_data_by_uuid(paste_uuid, &[paste_state::LOADED])
    }

    /// Looks up a non-deleted paste by `pasteUuid` restricted to `states`.
    pub fn get_paste_data_by_uuid(
        &self,
        paste_uuid: &str,
        states: &[i32],
    ) -> Result<Option<PasteData>> {
        if paste_uuid.trim().is_empty() || states.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT * FROM PasteDataEntity
WHERE pasteUuid = ?1 AND pasteState != -1 AND pasteState IN {}
LIMIT 1",
            in_list(2, states.len())
        );
        let params: Vec<Value> = std::iter::once(Value::Text(paste_uuid.to_owned()))
            .chain(states.iter().map(|s| Value::Integer(i64::from(*s))))
            .collect();
        self.database
            .read_connection()?
            .query_row(&sql, params_from_iter(params), paste_data_from_row)
            .optional()
    }

    /// Looks up the most active/recent paste row matching `pasteUuid` across all states (including
    /// soft-deleted rows).
    pub fn get_paste_data_by_uuid_any_state(&self, paste_uuid: &str) -> Result<Option<PasteData>> {
        if paste_uuid.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT * FROM PasteDataEntity
WHERE pasteUuid = ?1
ORDER BY pasteState DESC, id DESC
LIMIT 1",
                [paste_uuid],
                paste_data_from_row,
            )
            .optional()
    }

    /// Returns the local `id` of the active (`pasteState != -1`) row carrying `pasteUuid`.
    pub fn get_active_paste_id_by_uuid(&self, paste_uuid: &str) -> Result<Option<i64>> {
        if paste_uuid.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT id FROM PasteDataEntity
WHERE pasteUuid = ?1 AND pasteState != -1
LIMIT 1",
                [paste_uuid],
                |row| row.get(0),
            )
            .optional()
    }

    /// L3 legacy LAN peer deduplication probe: finds the newest active row from `app_instance_id`
    /// with matching `(hash, paste_type)` created at or after `min_create_time` whose `pasteUuid`
    /// was locally synthesized (`legacy:%`), making it eligible for canonical UUID backfill.
    pub fn find_recent_legacy_paste_by_origin_hash_type(
        &self,
        app_instance_id: &str,
        hash: &str,
        paste_type: i32,
        min_create_time: i64,
    ) -> Result<Option<PasteData>> {
        if app_instance_id.trim().is_empty() || hash.trim().is_empty() {
            return Ok(None);
        }
        self.database
            .read_connection()?
            .query_row(
                "SELECT * FROM PasteDataEntity
WHERE hash = ?1
  AND pasteType = ?2
  AND appInstanceId = ?3
  AND pasteState != -1
  AND pasteUuid LIKE 'legacy:%'
  AND createTime >= ?4
ORDER BY pasteState DESC, createTime DESC, id DESC
LIMIT 1",
                params![hash, paste_type, app_instance_id, min_create_time],
                paste_data_from_row,
            )
            .optional()
    }

    /// Backfills `pasteUuid` on an existing row by local `id`.
    pub fn update_paste_uuid(&self, id: i64, paste_uuid: &str) -> Result<bool> {
        let trimmed = paste_uuid.trim();
        if trimmed.is_empty() || trimmed.len() > PasteData::MAX_PASTE_UUID_LENGTH {
            return Ok(false);
        }
        let changed = self.database.write_connection().execute(
            "UPDATE PasteDataEntity SET pasteUuid = ?1 WHERE id = ?2",
            params![trimmed, id],
        )?;
        Ok(changed > 0)
    }

    fn get_paste_data(&self, id: i64, states: &[i32]) -> Result<Option<PasteData>> {
        let sql = format!(
            "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState IN {}",
            in_list(2, states.len())
        );
        let params: Vec<Value> = std::iter::once(Value::Integer(id))
            .chain(states.iter().map(|s| Value::Integer(i64::from(*s))))
            .collect();
        self.database
            .read_connection()?
            .query_row(&sql, params_from_iter(params), paste_data_from_row)
            .optional()
    }

    /// The ids among `ids` whose rows exist and are not marked deleted.
    pub fn filter_existing_ids(&self, ids: &[i64]) -> Result<Vec<i64>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT id FROM PasteDataEntity\nWHERE id IN {} AND pasteState != -1",
            in_list(1, ids.len())
        );
        self.query_ids(&sql, params_from_iter(ids))
    }

    pub fn get_remote_loading_paste_ids(&self) -> Result<Vec<i64>> {
        self.query_ids(
            "SELECT id FROM PasteDataEntity\nWHERE remote = 1 AND pasteState = 0",
            [],
        )
    }

    /// Kotlin `getDeletedPasteIds`: returns all paste row ids currently in `PasteState::DELETED`.
    pub fn get_deleted_paste_ids(&self) -> Result<Vec<i64>> {
        self.query_ids("SELECT id FROM PasteDataEntity\nWHERE pasteState = -1", [])
    }

    pub fn get_latest_loaded_paste_data(&self) -> Result<Option<PasteData>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT * FROM PasteDataEntity WHERE pasteState = 1 ORDER BY createTime DESC, id DESC LIMIT 1",
                [],
                paste_data_from_row,
            )
            .optional()
    }

    /// Loaded, untagged rows from the last day with the same content, while `exclude_id` is
    /// itself still loaded: when two copies are released at once, the one retired first must
    /// not retire the other.
    pub fn get_same_hash_paste_data_ids(
        &self,
        hash: &str,
        paste_type: i32,
        exclude_id: i64,
    ) -> Result<Vec<i64>> {
        let conn = self.database.read_connection()?;
        same_hash_paste_data_ids(&conn, hash, paste_type, exclude_id)
    }

    /// A loaded, locally collected row with the same content created inside
    /// (`min_create_time`, `max_create_time`): the keep-first dedup probe.
    pub fn get_recent_same_hash_local_paste_id(
        &self,
        hash: &str,
        paste_type: i32,
        min_create_time: i64,
        max_create_time: i64,
        exclude_id: i64,
    ) -> Result<Option<i64>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT id FROM PasteDataEntity
WHERE hash = ? AND
    pasteType = ? AND
    pasteState = 1 AND
    remote = 0 AND
    createTime > ? AND
    createTime < ? AND
    id != ?
LIMIT 1",
                params![
                    hash,
                    paste_type,
                    min_create_time,
                    max_create_time,
                    exclude_id
                ],
                |row| row.get(0),
            )
            .optional()
    }

    /// Kotlin `PasteReleaseService.markDeleteSameHash` without reference files: a new local
    /// paste retires the loaded, untagged rows of the same type and hash from the last day. The
    /// probe and the marks share one write transaction, so a concurrent release of the same
    /// content sees this one's result. Returns the queued delete tasks.
    pub fn mark_delete_same_hash(&self, id: i64, paste_type: i32, hash: &str) -> Result<Vec<i64>> {
        self.mark_delete_same_hash_unless(id, paste_type, hash, |_| false)
    }

    /// [`Self::mark_delete_same_hash`], keeping the rows `keep` selects (Kotlin's `ownsAnyFile`
    /// for a reference to files another row owns). `keep` runs inside the write transaction.
    pub fn mark_delete_same_hash_unless(
        &self,
        id: i64,
        paste_type: i32,
        hash: &str,
        keep: impl Fn(&PasteData) -> bool,
    ) -> Result<Vec<i64>> {
        if hash.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let mut ids = Vec::new();
        for same in same_hash_paste_data_ids(&tx, hash, paste_type, id)? {
            let row = tx
                .query_row(
                    "SELECT * FROM PasteDataEntity WHERE id = ?1 AND pasteState != -1",
                    [same],
                    paste_data_from_row,
                )
                .optional()?;
            if !row.as_ref().is_some_and(&keep) {
                ids.push(same);
            }
        }
        let tasks = if ids.is_empty() {
            Vec::new()
        } else {
            mark_deleted_and_queue_delete_tasks(&tx, &ids)?
        };
        tx.commit()?;
        Ok(tasks)
    }

    /// Kotlin's discard of a duplicate local image (`releaseLocalImageDeduped`): the row gets its
    /// final items, so deleting it clears the files just written, and is marked deleted with
    /// its delete task, in one transaction. Returns the queued task.
    #[allow(clippy::too_many_arguments)]
    pub fn discard_loaded_duplicate(
        &self,
        id: i64,
        paste_appear_item: &PasteItem,
        paste_collection: &PasteCollection,
        paste_type: i32,
        size: i64,
        hash: &str,
    ) -> Result<Vec<i64>> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "UPDATE PasteDataEntity
SET pasteAppearItem = :pasteAppearItem,
    pasteCollection = :pasteCollection,
    pasteState = 1,
    pasteType = :pasteType,
    pasteSearchContent = NULL,
    size = :size,
    hash = :hash
WHERE id = :id",
            rusqlite::named_params! {
                ":pasteAppearItem": paste_appear_item.to_stored_json(),
                ":pasteCollection": paste_collection.to_stored_json(),
                ":pasteType": paste_type,
                ":size": size,
                ":hash": hash,
                ":id": id,
            },
        )?;
        let tasks = mark_deleted_and_queue_delete_tasks(&tx, &[id])?;
        tx.commit()?;
        Ok(tasks)
    }
}

pub(super) fn same_hash_paste_data_ids(
    conn: &Connection,
    hash: &str,
    paste_type: i32,
    exclude_id: i64,
) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "SELECT id FROM PasteDataEntity
WHERE hash = :hash AND
    pasteType = :pasteType AND
    pasteState != -1 AND
    pasteState = 1 AND
    createTime > :createTime AND
    id != :id AND
    NOT EXISTS (
        SELECT 1 FROM PasteTagEntity
        WHERE PasteTagEntity.pasteId = PasteDataEntity.id
    ) AND
    EXISTS (
        SELECT 1 FROM PasteDataEntity AS probe
        WHERE probe.id = :id AND probe.pasteState = 1
    )",
    )?;
    statement
        .query_map(
            rusqlite::named_params! {
                ":hash": hash,
                ":pasteType": paste_type,
                ":createTime": now_epoch_millis() - DAY_MILLIS,
                ":id": exclude_id,
            },
            |row| row.get(0),
        )?
        .collect()
}

pub(super) fn retire_same_hash(conn: &Connection, paste: &PasteData, local_id: i64) -> Result<()> {
    if !paste.hash.is_empty() {
        let matches = same_hash_paste_data_ids(conn, &paste.hash, paste.paste_type, local_id)?;
        if !matches.is_empty() {
            mark_deleted_and_queue_delete_tasks(conn, &matches)?;
        }
    }
    reclaim_original_paste_uuid_if_freed(conn, paste, local_id)?;
    Ok(())
}

/// Transfers the sender's original non-legacy `pasteUuid` onto the surviving replacement row
/// inside the same transaction once older same-hash rows have been soft-deleted (freeing the
/// partial unique index `IdxPasteDataUuid WHERE pasteState != -1`). When another active row
/// (e.g. a tagged or >24h entry) still holds the UUID, the replacement keeps its freshly
/// generated UUID without violating uniqueness.
fn reclaim_original_paste_uuid_if_freed(
    conn: &Connection,
    paste: &PasteData,
    local_id: i64,
) -> Result<()> {
    let desired = paste.paste_uuid.trim();
    if desired.is_empty()
        || desired.len() > PasteData::MAX_PASTE_UUID_LENGTH
        || PasteData::is_legacy_synthesized_paste_uuid(desired)
    {
        return Ok(());
    }
    conn.execute(
        "UPDATE PasteDataEntity
SET pasteUuid = ?1
WHERE id = ?2
  AND pasteState != -1
  AND pasteUuid != ?1
  AND NOT EXISTS (
      SELECT 1 FROM PasteDataEntity
      WHERE pasteUuid = ?1 AND pasteState != -1 AND id != ?2
  )",
        params![desired, local_id],
    )?;
    Ok(())
}

pub(super) fn record_forked_remote_revision_in_tx(
    conn: &Connection,
    app_instance_id: &str,
    paste_uuid: &str,
    revision: u64,
    updated_at: i64,
) -> Result<()> {
    let origin = app_instance_id.trim();
    let uuid = paste_uuid.trim();
    if origin.is_empty() || uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(uuid) {
        return Ok(());
    }
    let rev_i64 = i64::try_from(revision).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO RemotePasteRevisionEntity(appInstanceId, pasteUuid, maxRevision, updatedAt)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(appInstanceId, pasteUuid) DO UPDATE SET
             maxRevision = MAX(RemotePasteRevisionEntity.maxRevision, excluded.maxRevision),
             updatedAt = excluded.updatedAt",
        params![origin, uuid, rev_i64, updated_at],
    )?;
    Ok(())
}

pub(super) fn get_forked_remote_max_revision_in_tx(
    conn: &Connection,
    app_instance_id: &str,
    paste_uuid: &str,
) -> Result<Option<u64>> {
    let origin = app_instance_id.trim();
    let uuid = paste_uuid.trim();
    if origin.is_empty() || uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(uuid) {
        return Ok(None);
    }
    let raw: Option<i64> = conn
        .query_row(
            "SELECT maxRevision FROM RemotePasteRevisionEntity
             WHERE appInstanceId = ?1 AND pasteUuid = ?2",
            params![origin, uuid],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.map(|v| u64::try_from(v.max(0)).unwrap_or(0)))
}

pub(super) fn clear_forked_remote_revision_in_tx(
    conn: &Connection,
    app_instance_id: &str,
    paste_uuid: &str,
) -> Result<()> {
    let origin = app_instance_id.trim();
    let uuid = paste_uuid.trim();
    if origin.is_empty() || uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(uuid) {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM RemotePasteRevisionEntity
         WHERE appInstanceId = ?1 AND pasteUuid = ?2",
        params![origin, uuid],
    )?;
    Ok(())
}
