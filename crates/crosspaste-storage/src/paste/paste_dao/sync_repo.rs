//! Remote sync pull/push cursors, receipt reservation and settlement, live paste delivery,
//! incoming file receive state machine, and startup interrupted-receive recovery.

use std::collections::HashSet;

use crosspaste_core::paste::{PasteCollection, PasteData, paste_state};
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::crud::retire_same_hash;
use super::{SqlPasteDao, insert_paste_data, update_file_path};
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
        let local_id = store_and_settle_receipt(&tx, paste, keep)?;
        tx.commit()?;
        Ok(local_id)
    }

    /// ACK a live delivery only after its history and receipt commit together. A live
    /// delivery can arrive behind the cursor, which is a high-water mark for history pulls.
    /// As in Kotlin, a live delivery is not deduplicated by its remote ID: a peer can reuse
    /// an ID for new content, and a repeated copy retires the older same-hash row.
    pub fn receive_live_paste(&self, paste: &PasteData, keep: bool) -> Result<LivePasteReceipt> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        match receive_permission(&tx, peer)? {
            None => return Ok(LivePasteReceipt::UnknownPeer),
            Some(false) => return Ok(LivePasteReceipt::ReceiveDisabled),
            Some(true) => {}
        }

        let local_id = if keep {
            let local_id = insert_paste_data(&tx, paste, paste_state::LOADED)?;
            retire_same_hash(&tx, paste, local_id)?;
            Some(local_id)
        } else {
            None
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
        self.complete_file_receive(paste, receipt, FileReceiveMode::Push)
    }

    pub fn complete_file_pull(&self, paste: &PasteData, receipt: i64) -> Result<bool> {
        self.complete_file_receive(paste, Some(receipt), FileReceiveMode::Pull)
    }

    fn complete_file_receive(
        &self,
        paste: &PasteData,
        receipt: Option<i64>,
        mode: FileReceiveMode,
    ) -> Result<bool> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let peer = &paste.app_instance_id;
        if mode == FileReceiveMode::Pull && !may_receive_from(&tx, peer)? {
            return Ok(false);
        }
        if let Some(remote_id) = receipt
            && !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM PastePendingReceiveEntity
WHERE appInstanceId = ? AND remotePasteId = ? AND localPasteId = ?)",
                params![peer, remote_id, paste.id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
        if tx.execute(
            "UPDATE PasteDataEntity SET pasteState = 1 WHERE id = ? AND appInstanceId = ? AND pasteState = 0",
            params![paste.id, peer],
        )? != 1
        {
            return Ok(false);
        }
        retire_same_hash(&tx, paste, paste.id)?;
        if let Some(remote_id) = receipt {
            settle_pull_receipt(&tx, peer, remote_id)?;
        }
        tx.commit()?;
        Ok(true)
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
