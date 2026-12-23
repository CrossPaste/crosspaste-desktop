//! Paste list/search queries (simple + FTS5), keyset cursor pagination, source lookups,
//! storage statistics, and cumulative-size cleanup boundary lookups.

use crosspaste_core::paste::{PasteData, PasteItem};
use rusqlite::types::Value;
use rusqlite::{Result, params};

use super::{RawPasteSnapshot, SqlPasteDao, raw_paste_snapshot_from_row};
use crate::paste::paste_search_fts_query;

/// The `WHERE` filters shared by `simpleSearch`, `simpleSearchAsc`, and `complexSearch`.
const SEARCH_FILTERS: &str = "CASE WHEN :appInstanceId IS NOT NULL
        THEN CASE WHEN :local
            THEN appInstanceId = :appInstanceId
            ELSE appInstanceId != :appInstanceId
        END
        ELSE TRUE
    END AND
    (:filterByPasteType OR (pasteType IN {types}) OR (:matchUnknownPasteType AND pasteType NOT IN (0, 1, 2, 3, 4, 5, 6))) AND
    CASE WHEN :tagId IS NOT NULL
        THEN EXISTS (
            SELECT 1 FROM PasteTagEntity
            WHERE PasteTagEntity.pasteId = PasteDataEntity.id
            AND PasteTagEntity.tagId = :tagId
        )
        ELSE TRUE
    END";

/// The filters of a paste search (Kotlin `searchPasteData` parameters).
#[derive(Debug, Clone)]
pub struct PasteSearch {
    /// Words every result's search content must have a word starting with; empty lists all.
    pub search_terms: Vec<String>,
    /// `Some(true)`: only this device's pastes; `Some(false)`: only other devices'.
    pub local: Option<bool>,
    /// Paste type codes to OR-match; empty (with `include_unknown_paste_type == false`) means every type.
    pub paste_type_list: Vec<i32>,
    /// When `true`, also match rows whose stored `pasteType` is outside the known `PasteType::ALL` codes.
    pub include_unknown_paste_type: bool,
    /// `true`: newest first.
    pub sort: bool,
    pub tag: Option<i64>,
    pub limit: i64,
}

impl PasteSearch {
    /// Kotlin's defaults: every device and type, newest first, no tag.
    pub fn new(search_terms: Vec<String>, limit: i64) -> Self {
        Self {
            search_terms,
            local: None,
            paste_type_list: Vec::new(),
            include_unknown_paste_type: false,
            sort: true,
            tag: None,
            limit,
        }
    }
}

/// Keyset cursor for stable `(created_at_ms, id)` pagination over [`PasteData`] rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl PasteCursor {
    pub const fn new(created_at_ms: i64, id: i64) -> Self {
        Self { created_at_ms, id }
    }

    pub fn from_paste(paste: &PasteData) -> Self {
        Self {
            created_at_ms: paste.create_time,
            id: paste.id,
        }
    }
}

/// One bounded page of [`PasteData`] results produced by keyset pagination.
#[derive(Debug, Clone, PartialEq)]
pub struct PastePage {
    pub items: Vec<PasteData>,
    /// Cursor of the last item in [`Self::items`] when more matching rows exist after this page.
    pub next_cursor: Option<PasteCursor>,
}

fn into_page(mut rows: Vec<PasteData>, limit: i64) -> PastePage {
    let limit_usize = usize::try_from(limit).unwrap_or(0);
    let has_more = rows.len() > limit_usize;
    if has_more {
        rows.truncate(limit_usize);
    }
    let next_cursor = if has_more {
        rows.last().map(PasteCursor::from_paste)
    } else {
        None
    };
    PastePage {
        items: rows,
        next_cursor,
    }
}

/// Kotlin `PasteResourceInfo`: aggregate item counts and byte sizes across active pastes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PasteResourceInfo {
    pub paste_count: i64,
    pub paste_size: i64,
    pub text_count: i64,
    pub text_size: i64,
    pub color_count: i64,
    pub color_size: i64,
    pub url_count: i64,
    pub url_size: i64,
    pub html_count: i64,
    pub html_size: i64,
    pub rtf_count: i64,
    pub rtf_size: i64,
    pub image_count: i64,
    pub image_size: i64,
    pub file_count: i64,
    pub file_size: i64,
}

impl PasteResourceInfo {
    fn add_item(&mut self, item: &PasteItem) {
        let size = item.size().max(0);
        self.paste_count = self.paste_count.saturating_add(1);
        self.paste_size = self.paste_size.saturating_add(size);
        match item {
            PasteItem::Text(_) => {
                self.text_count = self.text_count.saturating_add(1);
                self.text_size = self.text_size.saturating_add(size);
            }
            PasteItem::Color(_) => {
                self.color_count = self.color_count.saturating_add(1);
                self.color_size = self.color_size.saturating_add(size);
            }
            PasteItem::Url(_) => {
                self.url_count = self.url_count.saturating_add(1);
                self.url_size = self.url_size.saturating_add(size);
            }
            PasteItem::Html(_) => {
                self.html_count = self.html_count.saturating_add(1);
                self.html_size = self.html_size.saturating_add(size);
            }
            PasteItem::Rtf(_) => {
                self.rtf_count = self.rtf_count.saturating_add(1);
                self.rtf_size = self.rtf_size.saturating_add(size);
            }
            PasteItem::Images(_) => {
                self.image_count = self.image_count.saturating_add(1);
                self.image_size = self.image_size.saturating_add(size);
            }
            PasteItem::Files(_) => {
                self.file_count = self.file_count.saturating_add(1);
                self.file_size = self.file_size.saturating_add(size);
            }
        }
    }
}

impl SqlPasteDao {
    /// The query behind Kotlin `getPasteDataFlow`: the newest rows not marked deleted.
    pub fn get_paste_data_list(&self, limit: i64) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT * FROM PasteDataEntity WHERE pasteState != -1 ORDER BY createTime DESC, id DESC LIMIT ?",
            [limit],
        )
    }

    /// Stable `(created_at_ms, id)` cursor-paginated list of rows not marked deleted, newest first.
    pub fn get_paste_data_page(&self, limit: i64, after: Option<PasteCursor>) -> Result<PastePage> {
        if limit <= 0 {
            return Ok(PastePage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        let fetch_limit = limit.saturating_add(1);
        let rows = match after {
            None => self.query_paste_data(
                "SELECT * FROM PasteDataEntity \
                 WHERE pasteState != -1 \
                 ORDER BY createTime DESC, id DESC \
                 LIMIT ?1",
                [fetch_limit],
            )?,
            Some(cursor) => self.query_paste_data(
                "SELECT * FROM PasteDataEntity \
                 WHERE pasteState != -1 AND (createTime, id) < (?1, ?2) \
                 ORDER BY createTime DESC, id DESC \
                 LIMIT ?3",
                params![cursor.created_at_ms, cursor.id, fetch_limit],
            )?,
        };
        Ok(into_page(rows, limit))
    }

    /// Kotlin `searchPasteData`. Without search terms the list walks the `createTime` index
    /// (`simpleSearch` / `simpleSearchAsc`); with terms the FTS index drives the query
    /// (`complexSearch`), ordered stably by `(createTime, id)`.
    pub fn search_paste_data(&self, search: &PasteSearch) -> Result<Vec<PasteData>> {
        self.query_search_rows(search, search.limit, None)
    }

    /// Stable `(created_at_ms, id)` cursor-paginated variant of [`Self::search_paste_data`].
    ///
    /// Both the non-FTS and FTS paths order by `(createTime DESC, id DESC)` when `search.sort` is
    /// `true`, and `(createTime ASC, id ASC)` when `search.sort` is `false`.
    pub fn search_paste_data_page(
        &self,
        search: &PasteSearch,
        after: Option<PasteCursor>,
    ) -> Result<PastePage> {
        if search.limit <= 0 {
            return Ok(PastePage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
        let rows = self.query_search_rows(search, search.limit.saturating_add(1), after)?;
        Ok(into_page(rows, search.limit))
    }

    fn query_search_rows(
        &self,
        search: &PasteSearch,
        limit: i64,
        after: Option<PasteCursor>,
    ) -> Result<Vec<PasteData>> {
        // An empty type list with `include_unknown_paste_type == false` skips the type filter.
        // When filtering only unknown types, bind `NULL` in `pasteType IN (:type0)` so the `IN`
        // clause never matches known codes while the `:matchUnknownPasteType` branch matches
        // unrecognized codes.
        let filter_by_paste_type =
            search.paste_type_list.is_empty() && !search.include_unknown_paste_type;
        let type_values: Vec<Value> = if search.paste_type_list.is_empty() {
            vec![Value::Null]
        } else {
            search
                .paste_type_list
                .iter()
                .copied()
                .map(Value::from)
                .collect()
        };
        let type_names: Vec<String> = (0..type_values.len())
            .map(|i| format!(":type{i}"))
            .collect();
        let filters = SEARCH_FILTERS.replace("{types}", &format!("({})", type_names.join(", ")));

        let mut params: Vec<(String, Value)> = vec![
            (
                ":appInstanceId".into(),
                search.local.map_or(Value::Null, |_| {
                    Value::Text(self.app_info.app_instance_id.clone())
                }),
            ),
            (":local".into(), Value::from(search.local == Some(true))),
            (
                ":filterByPasteType".into(),
                Value::from(filter_by_paste_type),
            ),
            (
                ":matchUnknownPasteType".into(),
                Value::from(search.include_unknown_paste_type),
            ),
            (
                ":tagId".into(),
                search.tag.map_or(Value::Null, Value::Integer),
            ),
            (":number".into(), Value::Integer(limit)),
        ];
        params.extend(type_names.into_iter().zip(type_values));

        let direction = if search.sort { "DESC" } else { "ASC" };
        let cursor_clause = if let Some(cursor) = after {
            let op = if search.sort { "<" } else { ">" };
            params.push((
                ":cursorCreateTime".into(),
                Value::Integer(cursor.created_at_ms),
            ));
            params.push((":cursorId".into(), Value::Integer(cursor.id)));
            format!(
                "(PasteDataEntity.createTime, PasteDataEntity.id) {op} (:cursorCreateTime, :cursorId) AND\n    "
            )
        } else {
            String::new()
        };

        let sql = if search.search_terms.is_empty() {
            tracing::info!("Creating paste simpleSearch");
            // Two fixed-direction queries, so the list can use its (createTime, id) index.
            format!(
                "SELECT * FROM PasteDataEntity
WHERE
    pasteState != -1 AND
    {cursor_clause}{filters}
ORDER BY PasteDataEntity.createTime {direction}, PasteDataEntity.id {direction}
LIMIT :number"
            )
        } else {
            let search_query = paste_search_fts_query(&search.search_terms);
            tracing::info!("Creating paste query: {search_query}");
            params.push((":searchQuery".into(), Value::Text(search_query)));
            format!(
                "SELECT PasteDataEntity.*
FROM PasteDataEntity
JOIN PasteDataEntityFts ON PasteDataEntity.id = PasteDataEntityFts.rowid
WHERE
    pasteState != -1 AND
    PasteDataEntityFts MATCH (:searchQuery) AND
    {cursor_clause}{filters}
ORDER BY PasteDataEntity.createTime {direction}, PasteDataEntity.id {direction}
LIMIT :number"
            )
        };
        let named: Vec<(&str, &dyn rusqlite::ToSql)> = params
            .iter()
            .map(|(name, value)| (name.as_str(), value as &dyn rusqlite::ToSql))
            .collect();
        self.query_paste_data(&sql, named.as_slice())
    }

    /// Rows not marked deleted that were copied from the app `source`.
    pub fn search_by_source(&self, source: &str) -> Result<Vec<PasteData>> {
        self.query_paste_data(
            "SELECT PasteDataEntity.*\nFROM PasteDataEntity\nWHERE\n    pasteState != -1 AND\n    source = :source",
            [source],
        )
    }

    /// Like [`Self::search_by_source`], preserving each row's exact stored `pasteAppearItem`
    /// and `pasteCollection` column texts for raw-JSON CAS updates.
    pub fn search_by_source_snapshots(&self, source: &str) -> Result<Vec<RawPasteSnapshot>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(
            "SELECT PasteDataEntity.*\nFROM PasteDataEntity\nWHERE\n    pasteState != -1 AND\n    source = :source",
        )?;
        statement
            .query_map([source], raw_paste_snapshot_from_row)?
            .collect()
    }

    /// The source apps of this device's rows not marked deleted.
    pub fn get_distinct_sources(&self) -> Result<Vec<String>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(
            "SELECT DISTINCT source FROM PasteDataEntity WHERE source IS NOT NULL AND pasteState != -1 AND appInstanceId = :appInstanceId",
        )?;
        statement
            .query_map([&self.app_info.app_instance_id], |row| row.get(0))?
            .collect()
    }

    pub fn get_active_count(&self) -> Result<i64> {
        self.query_i64(
            "SELECT count(*) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
        )
    }

    /// Total size of the rows not marked deleted: all of them, or only the tagged ones.
    pub fn get_size(&self, all_or_tagged: bool) -> Result<i64> {
        let sql = if all_or_tagged {
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE pasteState != -1"
        } else {
            "SELECT SUM(size) FROM PasteDataEntity
WHERE pasteState != -1
  AND EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )"
        };
        self.query_sum(sql, [])
    }

    pub fn get_min_paste_data_create_time(&self) -> Result<Option<i64>> {
        self.database.read_connection()?.query_row(
            "SELECT MIN(createTime) FROM PasteDataEntity\nWHERE pasteState != -1",
            [],
            |row| row.get(0),
        )
    }

    pub fn get_size_by_time_less_than(&self, time: i64) -> Result<i64> {
        self.query_sum(
            "SELECT SUM(size) FROM PasteDataEntity\nWHERE createTime < ? AND pasteState != -1",
            [time],
        )
    }

    /// Kotlin `getPasteResourceInfo`: counts and sums item sizes across active (`pasteState != -1`)
    /// rows, optionally filtered to tagged (`Some(true)`) or untagged (`Some(false)`) rows.
    pub fn get_paste_resource_info(&self, tagged: Option<bool>) -> Result<PasteResourceInfo> {
        const BATCH_SIZE: i64 = 500;
        let tag_clause = match tagged {
            None => "",
            Some(true) => {
                " AND EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
            }
            Some(false) => {
                " AND NOT EXISTS (SELECT 1 FROM PasteTagEntity WHERE PasteTagEntity.pasteId = PasteDataEntity.id)"
            }
        };
        let sql = format!(
            "SELECT * FROM PasteDataEntity\nWHERE id > ?1 AND pasteState != -1{tag_clause}\nORDER BY id ASC\nLIMIT ?2"
        );
        let mut info = PasteResourceInfo::default();
        let mut after_id = -1i64;
        loop {
            let batch = self.query_paste_data(&sql, params![after_id, BATCH_SIZE])?;
            let Some(last) = batch.last() else {
                break;
            };
            after_id = last.id;
            for paste in &batch {
                for item in paste.appear_items() {
                    info.add_item(item);
                }
            }
        }
        Ok(info)
    }

    /// The `createTime` at which the oldest untagged rows add up to `target_size`, or `None`
    /// when they never do.
    pub fn find_clean_time_by_cumulative_size(&self, target_size: i64) -> Result<Option<i64>> {
        self.find_clean_cursor_by_cumulative_size(target_size, "pasteState != -1")
            .map(|cursor| cursor.map(|c| c.created_at_ms))
    }

    /// The `(createTime, id)` boundary at which the oldest untagged loaded rows add up to
    /// `target_size`, or `None` when they never do. Pair with [`Self::mark_delete_up_to_boundary`]
    /// so the row that crosses `target_size` is included in deletion.
    pub fn find_clean_boundary_by_cumulative_size(
        &self,
        target_size: i64,
    ) -> Result<Option<PasteCursor>> {
        self.find_clean_cursor_by_cumulative_size(target_size, "pasteState = 1")
    }

    fn find_clean_cursor_by_cumulative_size(
        &self,
        target_size: i64,
        state_predicate: &str,
    ) -> Result<Option<PasteCursor>> {
        self.find_clean_cursor_by_cumulative_size_inner(target_size, state_predicate, |_| {})
    }

    #[cfg(test)]
    pub(super) fn find_clean_cursor_by_cumulative_size_with_hook(
        &self,
        target_size: i64,
        state_predicate: &str,
        on_after_batch: impl FnMut(usize),
    ) -> Result<Option<PasteCursor>> {
        self.find_clean_cursor_by_cumulative_size_inner(
            target_size,
            state_predicate,
            on_after_batch,
        )
    }

    fn find_clean_cursor_by_cumulative_size_inner(
        &self,
        target_size: i64,
        state_predicate: &str,
        mut on_after_batch: impl FnMut(usize),
    ) -> Result<Option<PasteCursor>> {
        const BATCH_SIZE: i64 = 500;
        let mut conn = self.database.read_connection()?;
        let tx = conn.read_transaction()?;
        let sql = format!(
            "SELECT id, createTime, size FROM PasteDataEntity
WHERE {state_predicate}
  AND NOT EXISTS (
      SELECT 1 FROM PasteTagEntity
      WHERE PasteTagEntity.pasteId = PasteDataEntity.id
  )
  AND (createTime > :afterTime OR (createTime = :afterTime AND id > :afterId))
ORDER BY createTime ASC, id ASC
LIMIT :limit"
        );
        let mut statement = tx.prepare(&sql)?;
        let mut cumulative_size: i64 = 0;
        let (mut after_time, mut after_id) = (-1_i64, -1_i64);
        let mut batch_index = 0usize;
        loop {
            let batch: Vec<(i64, i64, i64)> = statement
                .query_map(
                    rusqlite::named_params! {
                        ":afterTime": after_time,
                        ":afterId": after_id,
                        ":limit": BATCH_SIZE,
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?
                .collect::<Result<_>>()?;
            let Some(&(last_id, last_time, _)) = batch.last() else {
                return Ok(None);
            };
            for (id, create_time, size) in batch {
                cumulative_size = cumulative_size.saturating_add(size.max(0));
                if cumulative_size >= target_size {
                    return Ok(Some(PasteCursor::new(create_time, id)));
                }
            }
            on_after_batch(batch_index);
            batch_index += 1;
            (after_time, after_id) = (last_time, last_id);
        }
    }
}
