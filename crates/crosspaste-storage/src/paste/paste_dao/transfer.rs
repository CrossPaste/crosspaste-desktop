//! Export pagination queries and offline storage-directory migration `basePath` rewriting.

use std::path::{Path, PathBuf};

use crosspaste_core::paste::PasteData;
use rusqlite::types::Value;
use rusqlite::{Connection, Result, params};

use super::{BASE_PATH_JSON_FILTER, SqlPasteDao, paste_data_from_row};
use crate::database::immediate;
use crate::paste::files::rewrite_managed_base_paths_in_paste;
use crate::paste::in_list;

impl SqlPasteDao {
    /// Kotlin `getExportNum`: counts active rows matching `types` and optional `only_tagged`.
    pub fn get_export_count(&self, types: &[i32], only_tagged: bool) -> Result<i64> {
        if types.is_empty() {
            return Ok(0);
        }
        let placeholders = in_list(1, types.len());
        let tag_clause = if only_tagged {
            " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT COUNT(*) FROM PasteDataEntity\nWHERE pasteState != -1 AND pasteType IN {placeholders}{tag_clause}"
        );
        let params: Vec<Value> = types
            .iter()
            .map(|&t| Value::Integer(i64::from(t)))
            .collect();
        let conn = self.database.read_connection()?;
        conn.query_row(&sql, rusqlite::params_from_iter(params), |row| row.get(0))
    }

    /// Kotlin `getExportPasteData`: reads a batch of active rows after `after_id` matching
    /// `types` and optional `only_tagged`, ordered by `id ASC`.
    pub fn get_export_paste_batch(
        &self,
        after_id: i64,
        limit: i64,
        types: &[i32],
        only_tagged: bool,
    ) -> Result<Vec<PasteData>> {
        if types.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let placeholders = in_list(2, types.len());
        let limit_param = 2 + types.len();
        let tag_clause = if only_tagged {
            " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT * FROM PasteDataEntity\nWHERE id > ?1 AND pasteState != -1 AND pasteType IN {placeholders}{tag_clause}\nORDER BY id ASC\nLIMIT ?{limit_param}"
        );
        let mut params = Vec::with_capacity(types.len() + 2);
        params.push(Value::Integer(after_id));
        params.extend(types.iter().map(|&t| Value::Integer(i64::from(t))));
        params.push(Value::Integer(limit));
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(&sql)?;
        statement
            .query_map(rusqlite::params_from_iter(params), paste_data_from_row)?
            .collect()
    }
}

/// Rewrites absolute `basePath` references pointing inside any migrated `(origin_dir, target_dir)`
/// mapping in an offline SQLite database copy (`crosspaste.db`) during storage directory
/// migration, preserving all unmigrated and external `basePath` values untouched. Returns the
/// number of updated rows.
pub fn rewrite_managed_base_paths(
    db_path: &Path,
    migrated_dirs: &[(PathBuf, PathBuf)],
) -> Result<usize> {
    if migrated_dirs.is_empty() {
        return Ok(0);
    }
    let mut conn = Connection::open(db_path)?;
    conn.pragma_update(None, "busy_timeout", 10_000)?;
    let dir_mappings: Vec<(PathBuf, Option<PathBuf>, PathBuf)> = migrated_dirs
        .iter()
        .map(|(from_dir, to_dir)| {
            (
                from_dir.clone(),
                std::fs::canonicalize(from_dir).ok(),
                to_dir.clone(),
            )
        })
        .collect();

    let tx = immediate(&mut conn)?;
    let candidates: Vec<(i64, Option<String>, String)> = {
        let sql = format!(
            "SELECT id, pasteAppearItem, pasteCollection
FROM PasteDataEntity
WHERE {BASE_PATH_JSON_FILTER}"
        );
        let mut stmt = tx.prepare(&sql)?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_>>()?
    };

    let mut updated = 0usize;
    {
        let mut update_stmt = tx.prepare(
            "UPDATE PasteDataEntity
SET pasteAppearItem = ?1,
    pasteCollection = ?2
WHERE id = ?3",
        )?;
        for (id, appear_json, collection_json) in candidates {
            if let Some((new_appear, new_collection)) = rewrite_managed_base_paths_in_paste(
                appear_json.as_deref(),
                &collection_json,
                &dir_mappings,
            ) {
                update_stmt.execute(params![new_appear, new_collection, id])?;
                updated += 1;
            }
        }
    }
    tx.commit()?;
    // Fold any replayed `-wal` frames into the migrated database file before closing.
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(updated)
}
