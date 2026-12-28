//! Remote sync pull/push cursors, receipt reservation and settlement, live paste delivery,
//! incoming file receive state machine, and startup interrupted-receive recovery.

use std::collections::HashSet;

use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, SameUuidConflictAction, paste_state,
};
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::crud::{
    clear_forked_remote_revision_in_tx, get_forked_remote_max_revision_in_tx, retire_same_hash,
};
use super::{
    SqlPasteDao, insert_paste_data, paste_data_from_row, search_content, update_file_path,
};
use crate::cloud::{CloudPendingFallback, pending_fallback_dao, sync_state_dao};
use crate::database::immediate;
use crate::paste::files::{FileReceiveMode, bind_external_receive_paths, bind_file_receive_paths};
use crate::paste::in_list;

/// Result of handling a live paste against the current persisted receive permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePasteReceipt {
    Accepted { local_id: Option<i64> },
    UnknownPeer,
    ReceiveDisabled,
}

/// Reason an atomic in-transaction cloud guard suppressed persisting or finalizing a paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InTransactionGuardReject {
    Tombstoned,
    DuplicatePasteUuid,
}

/// Result of handling an inbound cloud clipboard item inside one atomic SQLite transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudPasteReceipt {
    Accepted {
        local_id: Option<i64>,
    },
    /// Same origin and unchanged content with a strictly higher `contentRevision`: the stored
    /// row's revision was advanced in place without writing the OS clipboard or relaying.
    RevisionAdvanced,
    ReceiveDisabled,
    Suppressed(InTransactionGuardReject),
}

/// Result of finalizing an inbound file receive (`LOADING` -> `LOADED`) atomically with
/// tombstone & duplicate-UUID verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompleteFileReceiveOutcome {
    Committed,
    NotFoundOrStale,
    Suppressed(InTransactionGuardReject),
}

/// Result of atomically reserving a `LOADING` row for a cloud blob download (`CloudBlobKind::Image`,
/// `File`, or `Archive`) while guarding against tombstones, `allowReceive = false`, already-`LOADED`
/// duplicates, and concurrent LAN `LOADING` receives.
#[derive(Debug, Clone)]
pub enum CloudFileReceivePrepare {
    Prepared { local_id: i64 },
    ReceiveDisabled,
    Suppressed(InTransactionGuardReject),
    AlreadyLoaded(Box<PasteData>),
    ConcurrentLanLoading { local_id: i64 },
}

pub enum FileReceivePrepare {
    Prepared { receipt_bound: bool },
    UnknownPeer,
    ReceiveDisabled,
    AlreadyReceiving,
    NoPendingReceipt,
}

impl SqlPasteDao {
    /// The legacy pull window, optionally restricted to pastes created after a timestamp.
    /// Excludes local-only MCP-created items (`source = 'MCP'`).
    pub fn get_recent_paste_data(
        &self,
        after_create_time: Option<i64>,
        limit: i64,
    ) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity
WHERE appInstanceId = ?1 AND pasteState = 1 AND COALESCE(source, '') != 'MCP' AND (?2 IS NULL OR createTime > ?2)
ORDER BY id DESC LIMIT ?3",
            params![self.app_info.app_instance_id, after_create_time, limit],
        )
    }

    /// The newest local, loaded pastes with an id strictly above the peer's receipt cursor.
    /// Older rows beyond this recent window are outside the reconnect pull.
    /// Excludes local-only MCP-created items (`source = 'MCP'`).
    pub fn get_recent_paste_data_after_id(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity
WHERE appInstanceId = ?1 AND pasteState = 1 AND COALESCE(source, '') != 'MCP' AND id > ?2
ORDER BY id DESC LIMIT ?3",
            params![self.app_info.app_instance_id, after_id, limit],
        )
    }

    /// The receipt cursor, rewound to include the oldest unfinished item. Start at zero only
    /// when the peer has no local history. Existing history without a receipt cursor has no
    /// remote ID baseline. An unfinished receipt without an active landing can
    /// still be retried from just before its ID without pulling from zero.
    pub fn pull_after_id(&self, peer: &str) -> Result<Option<i64>> {
        let conn = self.database.read_connection()?;
        conn.query_row(
            "SELECT CASE
    WHEN cursor.remotePasteId IS NOT NULL THEN MIN(cursor.remotePasteId, COALESCE(pending.afterId, cursor.remotePasteId))
    WHEN EXISTS (SELECT 1 FROM PasteDataEntity history WHERE history.appInstanceId = device.appInstanceId)
        THEN pending.retryAfterId
    ELSE 0
END
FROM SyncRuntimeInfoEntity device
LEFT JOIN PasteRemoteCursorEntity cursor USING (appInstanceId)
LEFT JOIN (
    SELECT receipt.appInstanceId, MIN(receipt.remotePasteId) - 1 AS afterId,
           MIN(CASE WHEN landing.id IS NULL THEN receipt.remotePasteId END) - 1 AS retryAfterId
    FROM PastePendingReceiveEntity receipt
    LEFT JOIN PasteDataEntity landing ON landing.id = receipt.localPasteId AND landing.pasteState != -1
    WHERE receipt.appInstanceId = ?1 GROUP BY receipt.appInstanceId
) pending USING (appInstanceId)
WHERE device.appInstanceId = ?1 AND device.allowReceive = 1",
            [peer],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
    }

    /// Reserves the selected batch before any individual record can advance the cursor.
    /// Returns the IDs still needing work, including unfinished receipts below the cursor.
    pub fn reserve_pull_receipts(&self, peer: &str, ids: &[i64]) -> Result<Vec<i64>> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        if !may_receive_from(&tx, peer)? {
            return Ok(Vec::new());
        }
        let cursor = remote_paste_cursor(&tx, peer)?;
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        for &id in ids {
            if id <= 0 || !seen.insert(id) {
                continue;
            }
            match pending_paste_state(&tx, peer, id)? {
                Some(Some(paste_state::LOADED)) => settle_pull_receipt(&tx, peer, id)?,
                Some(Some(_)) => continue,
                None if id <= cursor => continue,
                _ => {
                    tx.execute(
                        "INSERT OR IGNORE INTO PastePendingReceiveEntity(appInstanceId, remotePasteId)
VALUES (?, ?)",
                        params![peer, id],
                    )?;
                    selected.push(id);
                }
            }
        }
        tx.commit()?;
        Ok(selected)
    }

    /// Finishes a reserved pull receipt. A policy discard settles the ID without a history
    /// row. Otherwise the row insert, the retirement of older same-hash rows, and the
    /// receipt settlement commit together.
    pub fn complete_pull_receipt(&self, paste: &PasteData, keep: bool) -> Result<Option<i64>> {
        self.complete_pull_receipt_with_account(paste, keep, None)
    }

    /// Like [`Self::complete_pull_receipt`], atomically suppressing persistence inside the same
    /// `IMMEDIATE` transaction if `paste.paste_uuid` matches a `CloudTombstoneEntity` for
    /// `active_account_id` or an already-`LOADED` row while still settling the LAN pull receipt.
    pub fn complete_pull_receipt_with_account(
        &self,
        paste: &PasteData,
        keep: bool,
        active_account_id: Option<&str>,
    ) -> Result<Option<i64>> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        let id = paste.id;
        if !may_receive_from(&tx, peer)?
            || !tx.query_row(
                "SELECT EXISTS (
    SELECT 1 FROM PastePendingReceiveEntity receipt
    LEFT JOIN PasteDataEntity paste ON paste.id = receipt.localPasteId AND paste.pasteState != -1
    WHERE receipt.appInstanceId = ? AND receipt.remotePasteId = ? AND paste.id IS NULL
)",
                params![peer, id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        let guard_outcome = if keep {
            check_cloud_ingest_guard_in_tx(
                &tx,
                active_account_id,
                &paste.paste_uuid,
                Some(paste),
                None,
            )?
        } else {
            InTxGuardOutcome::Allow
        };
        let local_id = match guard_outcome {
            InTxGuardOutcome::Allow => {
                let local_id = store_and_settle_receipt(&tx, paste, keep)?;
                if let Some(inserted_id) = local_id {
                    clear_forked_remote_revision_in_tx(
                        &tx,
                        &paste.app_instance_id,
                        &paste.paste_uuid,
                    )?;
                    clear_superseded_fallbacks_in_tx(
                        &tx,
                        inserted_id,
                        active_account_id,
                        &paste.paste_uuid,
                    )?;
                }
                local_id
            }
            InTxGuardOutcome::AdvanceRevisionOnly(existing) => {
                advance_paste_content_revision_in_tx(&tx, &existing, paste.content_revision())?;
                clear_superseded_fallbacks_in_tx(
                    &tx,
                    existing.id,
                    active_account_id,
                    &paste.paste_uuid,
                )?;
                settle_pull_receipt(&tx, peer, id)?;
                None
            }
            InTxGuardOutcome::UpdateInPlace(existing) => {
                let updated_id = update_superseded_paste_in_place(&tx, &existing, paste)?;
                retire_same_hash(&tx, paste, updated_id)?;
                clear_superseded_fallbacks_in_tx(
                    &tx,
                    updated_id,
                    active_account_id,
                    &paste.paste_uuid,
                )?;
                settle_pull_receipt(&tx, peer, id)?;
                Some(updated_id)
            }
            InTxGuardOutcome::Suppress(_) => store_and_settle_receipt(&tx, paste, false)?,
        };
        tx.commit()?;
        Ok(local_id)
    }

    /// ACK a live delivery only after its history and receipt commit together. A live
    /// delivery can arrive behind the cursor, which is a high-water mark for history pulls.
    /// As in Kotlin, a live delivery is not deduplicated by its remote ID: a peer can reuse
    /// an ID for new content, and a repeated copy retires the older same-hash row.
    pub fn receive_live_paste(&self, paste: &PasteData, keep: bool) -> Result<LivePasteReceipt> {
        self.receive_live_paste_with_account(paste, keep, None)
    }

    /// Like [`Self::receive_live_paste`], atomically checking `CloudTombstoneEntity` (for
    /// `active_account_id`) and active `LOADED` `pasteUuid` duplicates inside the `IMMEDIATE`
    /// write transaction so an in-flight LAN delivery cannot resurrect a concurrently tombstoned
    /// item.
    pub fn receive_live_paste_with_account(
        &self,
        paste: &PasteData,
        keep: bool,
        active_account_id: Option<&str>,
    ) -> Result<LivePasteReceipt> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        match receive_permission(&tx, peer)? {
            None => return Ok(LivePasteReceipt::UnknownPeer),
            Some(false) => return Ok(LivePasteReceipt::ReceiveDisabled),
            Some(true) => {}
        }

        let guard_outcome = if keep {
            check_cloud_ingest_guard_in_tx(
                &tx,
                active_account_id,
                &paste.paste_uuid,
                Some(paste),
                None,
            )?
        } else {
            InTxGuardOutcome::Allow
        };
        let local_id = match guard_outcome {
            InTxGuardOutcome::Allow if keep => {
                let local_id = insert_paste_data(&tx, paste, paste_state::LOADED)?;
                retire_same_hash(&tx, paste, local_id)?;
                clear_forked_remote_revision_in_tx(&tx, &paste.app_instance_id, &paste.paste_uuid)?;
                clear_superseded_fallbacks_in_tx(
                    &tx,
                    local_id,
                    active_account_id,
                    &paste.paste_uuid,
                )?;
                Some(local_id)
            }
            InTxGuardOutcome::Allow | InTxGuardOutcome::Suppress(_) => None,
            InTxGuardOutcome::AdvanceRevisionOnly(existing) => {
                advance_paste_content_revision_in_tx(&tx, &existing, paste.content_revision())?;
                clear_superseded_fallbacks_in_tx(
                    &tx,
                    existing.id,
                    active_account_id,
                    &paste.paste_uuid,
                )?;
                None
            }
            InTxGuardOutcome::UpdateInPlace(existing) => {
                let updated_id = update_superseded_paste_in_place(&tx, &existing, paste)?;
                retire_same_hash(&tx, paste, updated_id)?;
                clear_superseded_fallbacks_in_tx(
                    &tx,
                    updated_id,
                    active_account_id,
                    &paste.paste_uuid,
                )?;
                Some(updated_id)
            }
        };
        if paste.id > 0 {
            // A reused ID can already belong to an unfinished file receive. Keep that
            // receive's claim so it can still finish, or be released by its own cleanup.
            match pending_paste_state(&tx, peer, paste.id)? {
                Some(Some(state)) if state != paste_state::LOADED => {
                    advance_pull_cursor(&tx, peer, paste.id)?;
                }
                _ => settle_pull_receipt(&tx, peer, paste.id)?,
            }
        }
        tx.commit()?;
        Ok(LivePasteReceipt::Accepted { local_id })
    }

    /// Atomically ingests a cloud-delivered non-file paste inside one `IMMEDIATE` transaction:
    /// 1. Enforces unified `allowReceive` (preferring LAN `SyncRuntimeInfoEntity` for Dual peers,
    ///    falling back to `CloudAccountDeviceEntity`, defaulting to allowed if not yet cached).
    /// 2. Checks `CloudTombstoneEntity` and `LOADED` `pasteUuid` duplicates before inserting.
    /// 3. Inserts the row as `LOADED`, retires same-hash duplicates, and clears any superseded
    ///    `CloudPendingFallbackEntity`.
    pub fn receive_cloud_paste(
        &self,
        account_id: &str,
        paste: &PasteData,
        keep: bool,
    ) -> Result<CloudPasteReceipt> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        if !cloud_receive_allowed(&tx, account_id, peer)? {
            return Ok(CloudPasteReceipt::ReceiveDisabled);
        }
        let receipt = if keep {
            match check_cloud_ingest_guard_in_tx(
                &tx,
                Some(account_id),
                &paste.paste_uuid,
                Some(paste),
                None,
            )? {
                InTxGuardOutcome::Allow => {
                    let local_id = insert_paste_data(&tx, paste, paste_state::LOADED)?;
                    retire_same_hash(&tx, paste, local_id)?;
                    clear_forked_remote_revision_in_tx(
                        &tx,
                        &paste.app_instance_id,
                        &paste.paste_uuid,
                    )?;
                    clear_superseded_fallbacks_in_tx(
                        &tx,
                        local_id,
                        Some(account_id),
                        &paste.paste_uuid,
                    )?;
                    CloudPasteReceipt::Accepted {
                        local_id: Some(local_id),
                    }
                }
                InTxGuardOutcome::AdvanceRevisionOnly(existing) => {
                    advance_paste_content_revision_in_tx(&tx, &existing, paste.content_revision())?;
                    clear_superseded_fallbacks_in_tx(
                        &tx,
                        existing.id,
                        Some(account_id),
                        &paste.paste_uuid,
                    )?;
                    CloudPasteReceipt::RevisionAdvanced
                }
                InTxGuardOutcome::UpdateInPlace(existing) => {
                    let updated_id = update_superseded_paste_in_place(&tx, &existing, paste)?;
                    retire_same_hash(&tx, paste, updated_id)?;
                    clear_superseded_fallbacks_in_tx(
                        &tx,
                        updated_id,
                        Some(account_id),
                        &paste.paste_uuid,
                    )?;
                    CloudPasteReceipt::Accepted {
                        local_id: Some(updated_id),
                    }
                }
                InTxGuardOutcome::Suppress(reject) => {
                    return Ok(CloudPasteReceipt::Suppressed(reject));
                }
            }
        } else {
            CloudPasteReceipt::Accepted { local_id: None }
        };
        tx.commit()?;
        Ok(receipt)
    }

    pub fn prepare_file_push(&self, paste: &mut PasteData) -> Result<FileReceivePrepare> {
        self.prepare_file_receive(paste, FileReceiveMode::Push)
    }

    /// Claim an existing receipt. A push may already be receiving the same remote ID or
    /// may have settled it since the history batch was reserved.
    pub fn prepare_file_pull(&self, paste: &mut PasteData) -> Result<bool> {
        self.prepare_file_receive(paste, FileReceiveMode::Pull)
            .map(|result| matches!(result, FileReceivePrepare::Prepared { .. }))
    }

    /// A live notification can request any positive sender ID, even below the history cursor.
    pub fn prepare_live_file_pull(&self, paste: &mut PasteData) -> Result<FileReceivePrepare> {
        self.prepare_file_receive(paste, FileReceiveMode::LivePull)
    }

    /// Bind the receipt to the new loading row before allocating files. The caller validates
    /// the metadata before calling this method.
    fn prepare_file_receive(
        &self,
        paste: &mut PasteData,
        mode: FileReceiveMode,
    ) -> Result<FileReceivePrepare> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = paste.app_instance_id.clone();
        let remote_id = paste.id;
        match receive_permission(&tx, &peer)? {
            None => return Ok(FileReceivePrepare::UnknownPeer),
            Some(false) => return Ok(FileReceivePrepare::ReceiveDisabled),
            Some(true) => {}
        }
        let pending = if remote_id > 0 {
            pending_paste_state(&tx, &peer, remote_id)?
        } else {
            None
        };
        if matches!(pending, Some(Some(_))) {
            return Ok(FileReceivePrepare::AlreadyReceiving);
        }
        let receipt_bound = remote_id > 0
            && (mode == FileReceiveMode::LivePull
                || pending.is_some()
                || remote_id > remote_paste_cursor(&tx, &peer)?);
        if (mode == FileReceiveMode::Pull && pending.is_none())
            || (mode == FileReceiveMode::LivePull && !receipt_bound)
        {
            return Ok(FileReceivePrepare::NoPendingReceipt);
        }
        // Persist a placeholder without sender file paths first: if an earlier step or future
        // refactor fails before `update_file_path` writes the locally bound paths, startup
        // cleanup must never interpret the sender's `relative_path_list` as locally owned.
        let placeholder = PasteData {
            paste_appear_item: None,
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            ..paste.clone()
        };
        paste.id = insert_paste_data(&tx, &placeholder, paste_state::LOADING)?;
        paste.paste_state = paste_state::LOADING;
        bind_file_receive_paths(paste, mode);
        update_file_path(&tx, paste, false)?;
        if receipt_bound {
            tx.execute(
                "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId)
VALUES (?, ?, ?)
ON CONFLICT(appInstanceId, remotePasteId) DO UPDATE SET localPasteId = excluded.localPasteId",
                params![peer, remote_id, paste.id],
            )?;
        }
        tx.commit()?;
        Ok(FileReceivePrepare::Prepared { receipt_bound })
    }

    /// Publish a fully written file push and settle only its own receipt in one transaction.
    pub fn complete_file_push(&self, paste: &PasteData, receipt: Option<i64>) -> Result<bool> {
        Ok(matches!(
            self.complete_file_push_with_account(paste, receipt, None)?,
            CompleteFileReceiveOutcome::Committed
        ))
    }

    /// Like [`Self::complete_file_push`], enforcing atomic in-transaction `CloudTombstoneEntity`
    /// and duplicate `LOADED` `pasteUuid` interception plus `CloudPendingFallbackEntity` cleanup.
    pub fn complete_file_push_with_account(
        &self,
        paste: &PasteData,
        receipt: Option<i64>,
        active_account_id: Option<&str>,
    ) -> Result<CompleteFileReceiveOutcome> {
        self.complete_file_receive(paste, receipt, FileReceiveMode::Push, active_account_id)
    }

    pub fn complete_file_pull(&self, paste: &PasteData, receipt: i64) -> Result<bool> {
        Ok(matches!(
            self.complete_file_pull_with_account(paste, receipt, None)?,
            CompleteFileReceiveOutcome::Committed
        ))
    }

    /// Like [`Self::complete_file_pull`], enforcing atomic in-transaction `CloudTombstoneEntity`
    /// and duplicate `LOADED` `pasteUuid` interception plus `CloudPendingFallbackEntity` cleanup.
    pub fn complete_file_pull_with_account(
        &self,
        paste: &PasteData,
        receipt: i64,
        active_account_id: Option<&str>,
    ) -> Result<CompleteFileReceiveOutcome> {
        self.complete_file_receive(
            paste,
            Some(receipt),
            FileReceiveMode::Pull,
            active_account_id,
        )
    }

    fn complete_file_receive(
        &self,
        paste: &PasteData,
        receipt: Option<i64>,
        mode: FileReceiveMode,
        active_account_id: Option<&str>,
    ) -> Result<CompleteFileReceiveOutcome> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        if mode == FileReceiveMode::Pull && !may_receive_from(&tx, peer)? {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        }
        if let Some(remote_id) = receipt
            && !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM PastePendingReceiveEntity
WHERE appInstanceId = ? AND remotePasteId = ? AND localPasteId = ?)",
                params![peer, remote_id, paste.id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        }
        let stored_uuid: Option<String> = tx
            .query_row(
                "SELECT pasteUuid FROM PasteDataEntity
WHERE id = ? AND appInstanceId = ? AND pasteState = 0",
                params![paste.id, peer],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored_uuid) = stored_uuid else {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        };
        let effective_uuid = if !stored_uuid.trim().is_empty() {
            stored_uuid.as_str()
        } else {
            paste.paste_uuid.as_str()
        };
        if let InTxGuardOutcome::Suppress(reject) = check_cloud_ingest_guard_in_tx(
            &tx,
            active_account_id,
            effective_uuid,
            None,
            Some(paste.id),
        )? {
            clear_superseded_fallbacks_in_tx(&tx, paste.id, active_account_id, effective_uuid)?;
            if let Some(remote_id) = receipt {
                settle_pull_receipt(&tx, peer, remote_id)?;
            }
            tx.execute(
                "DELETE FROM PasteDataEntity WHERE id = ? AND pasteState = 0",
                [paste.id],
            )?;
            tx.commit()?;
            return Ok(CompleteFileReceiveOutcome::Suppressed(reject));
        }
        if tx.execute(
            "UPDATE PasteDataEntity SET pasteState = 1 WHERE id = ? AND appInstanceId = ? AND pasteState = 0",
            params![paste.id, peer],
        )? != 1
        {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        }
        retire_same_hash(&tx, paste, paste.id)?;
        clear_superseded_fallbacks_in_tx(&tx, paste.id, active_account_id, effective_uuid)?;
        if let Some(remote_id) = receipt {
            settle_pull_receipt(&tx, peer, remote_id)?;
        }
        tx.commit()?;
        Ok(CompleteFileReceiveOutcome::Committed)
    }

    /// Release a failed landing row and leave any numbered receipt available for retry.
    pub fn discard_file_receive(&self, id: i64) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "UPDATE PastePendingReceiveEntity SET localPasteId = NULL WHERE localPasteId = ?1
AND EXISTS (SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState = 0)",
            [id],
        )?;
        tx.execute(
            "DELETE FROM PasteDataEntity WHERE id = ? AND pasteState = 0",
            [id],
        )?;
        tx.commit()
    }

    /// Record the external landing before allocating files so startup can reclaim it.
    /// `resolve` picks the name each top-level entry gets in `directory`.
    pub fn bind_external_file_receive(
        &self,
        paste: &mut PasteData,
        directory: &str,
        resolve: &mut dyn FnMut(&str) -> String,
    ) -> Result<bool> {
        bind_external_receive_paths(paste, directory, resolve);
        update_file_path(&self.database.write_connection(), paste, true)
    }

    /// Updates a `LOADING` file-receive row's stored items (for example after local sanitization
    /// or case-collision deduplication of incoming filenames). Returns `false` if the row is no
    /// longer in `LOADING` state.
    pub fn update_loading_file_path(&self, paste: &PasteData) -> Result<bool> {
        update_file_path(&self.database.write_connection(), paste, true)
    }

    /// Checks whether inbound cloud sync from `origin_app_instance_id` is currently allowed under
    /// unified per-device `allowReceive` policy (`SyncRuntimeInfoEntity` / `CloudAccountDeviceEntity`).
    pub fn is_cloud_receive_allowed(
        &self,
        account_id: &str,
        origin_app_instance_id: &str,
    ) -> Result<bool> {
        let conn = self.database.connection();
        cloud_receive_allowed(&conn, account_id, origin_app_instance_id)
    }

    /// Atomically reserves a `LOADING` row for an inbound cloud file/image/archive download while
    /// enforcing unified `allowReceive`, `CloudTombstoneEntity`, already-`LOADED` `pasteUuid`
    /// deduplication, and concurrent LAN `LOADING` detection.
    pub fn prepare_cloud_file_receive_guarded(
        &self,
        account_id: &str,
        paste: &PasteData,
    ) -> Result<CloudFileReceivePrepare> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        if !cloud_receive_allowed(&tx, account_id, &paste.app_instance_id)? {
            return Ok(CloudFileReceivePrepare::ReceiveDisabled);
        }
        let uuid = paste.paste_uuid.trim();
        if !uuid.is_empty() && !PasteData::is_legacy_synthesized_paste_uuid(uuid) {
            let tombstoned: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM CloudTombstoneEntity
                    WHERE accountId = ?1 AND pasteUuid = ?2
                )",
                params![account_id, uuid],
                |row| row.get(0),
            )?;
            if tombstoned {
                return Ok(CloudFileReceivePrepare::Suppressed(
                    InTransactionGuardReject::Tombstoned,
                ));
            }
            let existing: Option<PasteData> = tx
                .query_row(
                    "SELECT * FROM PasteDataEntity
                     WHERE pasteUuid = ?1 AND pasteState IN (?2, ?3)
                     LIMIT 1",
                    params![uuid, paste_state::LOADING, paste_state::LOADED],
                    paste_data_from_row,
                )
                .optional()?;
            if let Some(existing) = existing {
                if existing.paste_state == paste_state::LOADED {
                    return Ok(CloudFileReceivePrepare::AlreadyLoaded(Box::new(existing)));
                }
                return Ok(CloudFileReceivePrepare::ConcurrentLanLoading {
                    local_id: existing.id,
                });
            }
        }
        let placeholder = PasteData {
            paste_appear_item: None,
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            ..paste.clone()
        };
        let local_id = insert_paste_data(&tx, &placeholder, paste_state::LOADING)?;
        tx.commit()?;
        Ok(CloudFileReceivePrepare::Prepared { local_id })
    }

    /// Atomically commits an inline cloud thumbnail preview row (`LOADING` -> `LOADED` with
    /// `cloudOriginalPending = true`), upserts its `CloudPendingFallbackEntity`, and advances
    /// `CloudSyncStateEntity.lastSeq` inside one SQLite `IMMEDIATE` transaction.
    pub fn commit_cloud_thumbnail_preview_and_advance_seq(
        &self,
        account_id: &str,
        paste: &PasteData,
        fallback: &CloudPendingFallback,
        synced_at: i64,
    ) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let stored_uuid: Option<String> = tx
            .query_row(
                "SELECT pasteUuid FROM PasteDataEntity
                 WHERE id = ?1 AND pasteState = ?2",
                params![paste.id, paste_state::LOADING],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored_uuid) = stored_uuid else {
            return Ok(false);
        };
        let effective_uuid = if !stored_uuid.trim().is_empty() {
            stored_uuid.as_str()
        } else {
            paste.paste_uuid.as_str()
        };
        if let InTxGuardOutcome::Suppress(_) = check_cloud_ingest_guard_in_tx(
            &tx,
            Some(account_id),
            effective_uuid,
            None,
            Some(paste.id),
        )? {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE PasteDataEntity
             SET pasteAppearItem = ?1,
                 pasteCollection = ?2,
                 pasteSearchContent = ?3,
                 size = ?4,
                 hash = ?5,
                 pasteState = ?6
             WHERE id = ?7 AND pasteState = ?8",
            params![
                paste
                    .paste_appear_item
                    .as_ref()
                    .map(PasteItem::to_stored_json),
                paste.paste_collection.to_stored_json(),
                search_content(paste),
                paste.size,
                paste.hash,
                paste_state::LOADED,
                paste.id,
                paste_state::LOADING,
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        pending_fallback_dao::upsert_in_conn(&tx, fallback)?;
        sync_state_dao::advance_last_seq_in_conn(&tx, account_id, fallback.seq, synced_at)?;
        tx.commit()?;
        Ok(true)
    }

    /// Atomically upgrades an existing `cloudOriginalPending` thumbnail preview row in place with
    /// full-resolution original image file paths and removes its `CloudPendingFallbackEntity`.
    pub fn upgrade_cloud_thumbnail_paste_in_place(
        &self,
        account_id: &str,
        paste: &PasteData,
    ) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let uuid = paste.paste_uuid.trim();
        if !uuid.is_empty() && !PasteData::is_legacy_synthesized_paste_uuid(uuid) {
            let tombstoned: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM CloudTombstoneEntity
                    WHERE accountId = ?1 AND pasteUuid = ?2
                )",
                params![account_id, uuid],
                |row| row.get(0),
            )?;
            if tombstoned {
                clear_superseded_fallbacks_in_tx(&tx, paste.id, Some(account_id), uuid)?;
                tx.commit()?;
                return Ok(false);
            }
        }
        let live: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ?1 AND pasteState != -1)",
            [paste.id],
            |row| row.get(0),
        )?;
        if !live {
            clear_superseded_fallbacks_in_tx(&tx, paste.id, Some(account_id), uuid)?;
            tx.commit()?;
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE PasteDataEntity
             SET pasteAppearItem = ?1,
                 pasteCollection = ?2,
                 pasteSearchContent = ?3,
                 size = ?4,
                 hash = ?5
             WHERE id = ?6 AND pasteState != -1",
            params![
                paste
                    .paste_appear_item
                    .as_ref()
                    .map(PasteItem::to_stored_json),
                paste.paste_collection.to_stored_json(),
                search_content(paste),
                paste.size,
                paste.hash,
                paste.id,
            ],
        )?;
        clear_superseded_fallbacks_in_tx(&tx, paste.id, Some(account_id), uuid)?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Atomically publishes a downloaded cloud file/image/archive row (`LOADING` -> `LOADED`)
    /// after verifying `CloudTombstoneEntity` and duplicate `LOADED` `pasteUuid` guards, retiring
    /// same-hash older rows, and removing `CloudPendingFallbackEntity`.
    pub fn complete_cloud_file_receive(
        &self,
        account_id: &str,
        paste: &PasteData,
    ) -> Result<CompleteFileReceiveOutcome> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let stored_uuid: Option<String> = tx
            .query_row(
                "SELECT pasteUuid FROM PasteDataEntity
                 WHERE id = ?1 AND pasteState = ?2",
                params![paste.id, paste_state::LOADING],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored_uuid) = stored_uuid else {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        };
        let effective_uuid = if !stored_uuid.trim().is_empty() {
            stored_uuid.as_str()
        } else {
            paste.paste_uuid.as_str()
        };
        if let InTxGuardOutcome::Suppress(reject) = check_cloud_ingest_guard_in_tx(
            &tx,
            Some(account_id),
            effective_uuid,
            None,
            Some(paste.id),
        )? {
            clear_superseded_fallbacks_in_tx(&tx, paste.id, Some(account_id), effective_uuid)?;
            tx.execute(
                "DELETE FROM PasteDataEntity WHERE id = ?1 AND pasteState = ?2",
                params![paste.id, paste_state::LOADING],
            )?;
            tx.commit()?;
            return Ok(CompleteFileReceiveOutcome::Suppressed(reject));
        }
        let changed = tx.execute(
            "UPDATE PasteDataEntity
             SET pasteAppearItem = ?1,
                 pasteCollection = ?2,
                 pasteSearchContent = ?3,
                 size = ?4,
                 hash = ?5,
                 pasteState = ?6
             WHERE id = ?7 AND pasteState = ?8",
            params![
                paste
                    .paste_appear_item
                    .as_ref()
                    .map(PasteItem::to_stored_json),
                paste.paste_collection.to_stored_json(),
                search_content(paste),
                paste.size,
                paste.hash,
                paste_state::LOADED,
                paste.id,
                paste_state::LOADING,
            ],
        )?;
        if changed != 1 {
            return Ok(CompleteFileReceiveOutcome::NotFoundOrStale);
        }
        retire_same_hash(&tx, paste, paste.id)?;
        clear_superseded_fallbacks_in_tx(&tx, paste.id, Some(account_id), effective_uuid)?;
        tx.commit()?;
        Ok(CompleteFileReceiveOutcome::Committed)
    }

    /// Kotlin `PastePullCursorManager.removeDevice`: forget what was pulled from a removed
    /// peer (both cursors and its pending receipts), so pairing again starts afresh. Pastes
    /// already received are kept.
    pub fn delete_remote_paste_cursors(&self, app_instance_id: &str) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        for table in [
            "PasteRemoteCursorEntity",
            "PastePendingReceiveEntity",
            "PastePullCursorEntity",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE appInstanceId = ?"),
                [app_instance_id],
            )?;
        }
        tx.commit()
    }
}

/// Kotlin `settleDeletedReceipts`: a deleted row that was the landing row of a pending receive
/// completes that receive and moves the device's remote cursor past it, so the paste is not
/// pulled again.
pub(super) fn settle_deleted_receipts(conn: &Connection, ids: &[i64]) -> Result<()> {
    let sql = format!(
        "SELECT appInstanceId, remotePasteId FROM PastePendingReceiveEntity WHERE localPasteId IN {}",
        in_list(1, ids.len())
    );
    let receipts: Vec<(String, i64)> = conn
        .prepare(&sql)?
        .query_map(params_from_iter(ids), |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()?;
    for (app_instance_id, remote_paste_id) in receipts {
        settle_pull_receipt(conn, &app_instance_id, remote_paste_id)?;
    }
    Ok(())
}

fn may_receive_from(conn: &Connection, peer: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM SyncRuntimeInfoEntity WHERE appInstanceId = ? AND allowReceive = 1)",
        [peer],
        |row| row.get(0),
    )
}

fn receive_permission(conn: &Connection, peer: &str) -> Result<Option<bool>> {
    conn.query_row(
        "SELECT allowReceive FROM SyncRuntimeInfoEntity WHERE appInstanceId = ?",
        [peer],
        |row| row.get(0),
    )
    .optional()
}

fn cloud_receive_allowed(conn: &Connection, account_id: &str, peer: &str) -> Result<bool> {
    // Dual peers (paired on LAN + same cloud account) use SyncRuntimeInfoEntity.allowReceive as
    // authoritative (kept in sync with CloudAccountDeviceEntity by DevicesService).
    if let Some(lan_allow) = receive_permission(conn, peer)? {
        return Ok(lan_allow);
    }
    if account_id.trim().is_empty() || peer.trim().is_empty() {
        return Ok(true);
    }
    let cloud_allow: Option<bool> = conn
        .query_row(
            "SELECT allowReceive FROM CloudAccountDeviceEntity
WHERE accountId = ?1 AND appInstanceId = ?2",
            params![account_id, peer],
            |row| row.get(0),
        )
        .optional()?;
    Ok(cloud_allow.unwrap_or(true))
}

enum InTxGuardOutcome {
    Allow,
    /// Same origin and unchanged content with strictly higher `contentRevision`: bump the stored
    /// row's revision in place so stale intermediate revisions cannot roll back newer content.
    AdvanceRevisionOnly(Box<PasteData>),
    /// Same origin, changed content, and strictly higher `contentRevision`: update the existing
    /// row in place (preserving its `id`, `favorite`, and `PasteTagEntity` tags).
    UpdateInPlace(Box<PasteData>),
    Suppress(InTransactionGuardReject),
}

fn check_cloud_ingest_guard_in_tx(
    conn: &Connection,
    active_account_id: Option<&str>,
    paste_uuid: &str,
    incoming_non_file: Option<&PasteData>,
    exclude_local_id: Option<i64>,
) -> Result<InTxGuardOutcome> {
    let trimmed_uuid = paste_uuid.trim();
    if trimmed_uuid.is_empty() || PasteData::is_legacy_synthesized_paste_uuid(trimmed_uuid) {
        return Ok(InTxGuardOutcome::Allow);
    }
    if let Some(account_id) = active_account_id
        .map(str::trim)
        .filter(|acc| !acc.is_empty())
    {
        let tombstoned: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM CloudTombstoneEntity
                WHERE accountId = ?1 AND pasteUuid = ?2
            )",
            params![account_id, trimmed_uuid],
            |row| row.get(0),
        )?;
        if tombstoned {
            return Ok(InTxGuardOutcome::Suppress(
                InTransactionGuardReject::Tombstoned,
            ));
        }
        let existing_loaded: Option<PasteData> = match exclude_local_id {
            Some(local_id) => conn
                .query_row(
                    "SELECT * FROM PasteDataEntity
                     WHERE pasteUuid = ?1 AND pasteState = 1 AND id != ?2
                     LIMIT 1",
                    params![trimmed_uuid, local_id],
                    paste_data_from_row,
                )
                .optional()?,
            None => conn
                .query_row(
                    "SELECT * FROM PasteDataEntity
                     WHERE pasteUuid = ?1 AND pasteState = 1
                     LIMIT 1",
                    [trimmed_uuid],
                    paste_data_from_row,
                )
                .optional()?,
        };
        if let Some(existing) = existing_loaded {
            if let Some(incoming) = incoming_non_file {
                return match incoming.classify_same_uuid_loaded(&existing) {
                    SameUuidConflictAction::Suppress => Ok(InTxGuardOutcome::Suppress(
                        InTransactionGuardReject::DuplicatePasteUuid,
                    )),
                    SameUuidConflictAction::AdvanceRevisionOnly => {
                        Ok(InTxGuardOutcome::AdvanceRevisionOnly(Box::new(existing)))
                    }
                    SameUuidConflictAction::UpdateContentInPlace => {
                        Ok(InTxGuardOutcome::UpdateInPlace(Box::new(existing)))
                    }
                };
            }
            return Ok(InTxGuardOutcome::Suppress(
                InTransactionGuardReject::DuplicatePasteUuid,
            ));
        }
    }
    // Check forked-remote revision watermark even when signed out: if the receiver earlier edited
    // a remote paste for `(origin, pasteUuid)` (detaching its active UUID), stale deliveries with
    // `revision <= maxRevision` must stay suppressed while strictly higher revisions (`> maxRevision`)
    // proceed cleanly without touching the receiver's local edit.
    if let Some(incoming) = incoming_non_file
        && let Some(max_rev) =
            get_forked_remote_max_revision_in_tx(conn, &incoming.app_instance_id, trimmed_uuid)?
        && incoming.content_revision() <= max_rev
    {
        return Ok(InTxGuardOutcome::Suppress(
            InTransactionGuardReject::DuplicatePasteUuid,
        ));
    }
    Ok(InTxGuardOutcome::Allow)
}

/// Atomically bumps `extraInfo.contentRevision` on an existing `LOADED` row when the same
/// origin delivers identical synced content at a higher revision (e.g. `X0 -> Y1 -> X2` arriving
/// as `X0 -> X2 -> Y1`), preserving all local metadata (`favorite`, tags, OpenGraph title, name).
fn advance_paste_content_revision_in_tx(
    conn: &Connection,
    existing: &PasteData,
    target_revision: u64,
) -> Result<()> {
    let Some(mut updated_item) = existing.paste_appear_item.clone() else {
        return Ok(());
    };
    if updated_item.content_revision() >= target_revision {
        return Ok(());
    }
    updated_item.set_content_revision(target_revision);
    conn.execute(
        "UPDATE PasteDataEntity
         SET pasteAppearItem = ?1
         WHERE id = ?2 AND pasteState = 1",
        params![updated_item.to_stored_json(), existing.id],
    )?;
    Ok(())
}

/// Atomically updates an existing `LOADED` remote row in place when a strictly newer edited
/// revision arrives from the same origin device, preserving `id`, `favorite`, canonical
/// `pasteUuid`, and every `PasteTagEntity` association.
fn update_superseded_paste_in_place(
    conn: &Connection,
    existing: &PasteData,
    incoming: &PasteData,
) -> Result<i64> {
    conn.execute(
        "UPDATE PasteDataEntity
         SET pasteAppearItem = ?1,
             pasteCollection = ?2,
             pasteType = ?3,
             source = ?4,
             size = ?5,
             hash = ?6,
             createTime = ?7,
             pasteSearchContent = ?8
         WHERE id = ?9 AND pasteState = 1",
        params![
            incoming
                .paste_appear_item
                .as_ref()
                .map(PasteItem::to_stored_json),
            incoming.paste_collection.to_stored_json(),
            incoming.paste_type,
            incoming.source,
            incoming.size,
            incoming.hash,
            incoming.create_time,
            search_content(incoming),
            existing.id,
        ],
    )?;
    Ok(existing.id)
}

fn clear_superseded_fallbacks_in_tx(
    conn: &Connection,
    local_paste_id: i64,
    active_account_id: Option<&str>,
    paste_uuid: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM CloudPendingFallbackEntity WHERE localPasteId = ?1",
        [local_paste_id],
    )?;
    if let Some(account_id) = active_account_id
        .map(str::trim)
        .filter(|acc| !acc.is_empty())
        && !paste_uuid.trim().is_empty()
    {
        conn.execute(
            "DELETE FROM CloudPendingFallbackEntity WHERE accountId = ?1 AND pasteUuid = ?2",
            params![account_id, paste_uuid.trim()],
        )?;
    }
    Ok(())
}

fn remote_paste_cursor(conn: &Connection, peer: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT remotePasteId FROM PasteRemoteCursorEntity WHERE appInstanceId = ?",
            [peer],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn pending_paste_state(conn: &Connection, peer: &str, id: i64) -> Result<Option<Option<i32>>> {
    conn.query_row(
        "SELECT paste.pasteState FROM PastePendingReceiveEntity receipt
LEFT JOIN PasteDataEntity paste ON paste.id = receipt.localPasteId AND paste.pasteState != -1
WHERE receipt.appInstanceId = ? AND receipt.remotePasteId = ?",
        params![peer, id],
        |row| row.get(0),
    )
    .optional()
}

/// Kotlin `releaseRemoteNonFilePaste`: a kept history paste retires older same-hash rows,
/// as a live delivery does.
fn store_and_settle_receipt(
    conn: &Connection,
    paste: &PasteData,
    keep: bool,
) -> Result<Option<i64>> {
    let local_id = if keep {
        let local_id = insert_paste_data(conn, paste, paste_state::LOADED)?;
        retire_same_hash(conn, paste, local_id)?;
        Some(local_id)
    } else {
        None
    };
    settle_pull_receipt(conn, &paste.app_instance_id, paste.id)?;
    Ok(local_id)
}

fn settle_pull_receipt(conn: &Connection, peer: &str, remote_id: i64) -> Result<()> {
    advance_pull_cursor(conn, peer, remote_id)?;
    conn.execute(
        "DELETE FROM PastePendingReceiveEntity WHERE appInstanceId = ? AND remotePasteId = ?",
        params![peer, remote_id],
    )?;
    Ok(())
}

fn advance_pull_cursor(conn: &Connection, peer: &str, remote_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, ?)
ON CONFLICT(appInstanceId) DO UPDATE SET
    remotePasteId = MAX(PasteRemoteCursorEntity.remotePasteId, excluded.remotePasteId)",
        params![peer, remote_id],
    )?;
    Ok(())
}
