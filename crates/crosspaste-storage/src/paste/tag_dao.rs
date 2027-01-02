//! Port of Kotlin `SqlPasteTagDao` (`TagDatabase.sq`), with its `PasteTagDao` and `QueryPasteTag`
//! interfaces, which have no other implementation. `getAllTagsFlow` is [`SqlPasteTagDao::get_all_tags`]
//! until the UI needs change notifications.
//!
//! Foreign keys are off (see [`crate::database`]), so links are removed explicitly before a
//! tag is deleted.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crosspaste_core::paste::{PasteTag, paste_state};
use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::in_list;
use crate::Database;
use crate::database::immediate;

/// Outcome of a validated tag-pin toggle inside a single SQLite write transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchPinOutcome {
    Updated(Vec<i64>),
    PasteNotFound,
    TagNotFound,
}

/// Outcome of an idempotent, validated tag bind/unbind inside a single SQLite write transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagLinkOutcome {
    /// The link was created (bind) or removed (unbind).
    Changed,
    /// The link was already present (bind) or already absent (unbind).
    AlreadyInState,
    /// The paste does not exist or is marked deleted.
    PasteNotFound,
    /// The tag does not exist.
    TagNotFound,
}

pub struct SqlPasteTagDao {
    database: Arc<Database>,
}

impl SqlPasteTagDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    /// Ordered by `sortOrder`.
    pub fn get_all_tags(&self) -> Result<Vec<PasteTag>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare("SELECT * FROM TagEntity ORDER BY sortOrder ASC")?;
        statement
            .query_map([], |row| {
                Ok(PasteTag {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    color: row.get(2)?,
                    sort_order: row.get(3)?,
                })
            })?
            .collect()
    }

    pub fn get_tag(&self, id: i64) -> Result<Option<PasteTag>> {
        let conn = self.database.read_connection()?;
        conn.query_row("SELECT * FROM TagEntity WHERE id = ?", [id], |row| {
            Ok(PasteTag {
                id: row.get(0)?,
                name: row.get(1)?,
                color: row.get(2)?,
                sort_order: row.get(3)?,
            })
        })
        .optional()
    }

    pub fn get_max_sort_order(&self) -> Result<i64> {
        let conn = self.database.read_connection()?;
        max_sort_order(&conn)
    }

    /// Places the new tag after every existing one.
    pub fn create_paste_tag(&self, name: &str, color: i64) -> Result<i64> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let sort_order = max_sort_order(&tx)? + 1;
        tx.execute(
            "INSERT INTO TagEntity(name, color, sortOrder) VALUES (?, ?, ?)",
            params![name, color, sort_order],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn update_paste_tag_name(&self, id: i64, name: &str) -> Result<()> {
        self.database.write_connection().execute(
            "UPDATE TagEntity SET name = ? WHERE id = ?",
            params![name, id],
        )?;
        Ok(())
    }

    pub fn update_paste_tag_color(&self, id: i64, color: i64) -> Result<()> {
        self.database.write_connection().execute(
            "UPDATE TagEntity SET color = ? WHERE id = ?",
            params![color, id],
        )?;
        Ok(())
    }

    /// Sort orders become 1, 2, ... in the given order.
    pub fn update_paste_tags_sort_order(&self, ordered_ids: &[i64]) -> Result<()> {
        if ordered_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        for (index, id) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE TagEntity SET sortOrder = ? WHERE id = ?",
                params![index as i64 + 1, id],
            )?;
        }
        tx.commit()
    }

    /// Kotlin `switchPinPasteTagBlock`: links the paste to the tag, or unlinks it if linked.
    pub fn switch_pin_paste_tag(&self, paste_data_id: i64, paste_tag_id: i64) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let pinned: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM PasteTagEntity WHERE pasteId = ? AND tagId = ?)",
            [paste_data_id, paste_tag_id],
            |row| row.get(0),
        )?;
        let sql = if pinned {
            "DELETE FROM PasteTagEntity WHERE pasteId = ? AND tagId = ?"
        } else {
            "INSERT INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)"
        };
        tx.execute(sql, [paste_data_id, paste_tag_id])?;
        tx.commit()
    }

    /// Validated variant of [`Self::switch_pin_paste_tag`] that verifies both a live (non-deleted)
    /// paste and an existing tag inside the same `BEGIN IMMEDIATE` write transaction so stale UI
    /// IDs can never insert orphaned rows into `PasteTagEntity` while foreign keys are off.
    pub fn switch_pin_paste_tag_checked(
        &self,
        paste_data_id: i64,
        paste_tag_id: i64,
    ) -> Result<SwitchPinOutcome> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        let paste_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ? AND pasteState != ?)",
            params![paste_data_id, paste_state::DELETED],
            |row| row.get(0),
        )?;
        if !paste_exists {
            return Ok(SwitchPinOutcome::PasteNotFound);
        }
        let tag_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM TagEntity WHERE id = ?)",
            [paste_tag_id],
            |row| row.get(0),
        )?;
        if !tag_exists {
            return Ok(SwitchPinOutcome::TagNotFound);
        }
        let pinned: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM PasteTagEntity WHERE pasteId = ? AND tagId = ?)",
            [paste_data_id, paste_tag_id],
            |row| row.get(0),
        )?;
        let sql = if pinned {
            "DELETE FROM PasteTagEntity WHERE pasteId = ? AND tagId = ?"
        } else {
            "INSERT INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)"
        };
        tx.execute(sql, [paste_data_id, paste_tag_id])?;
        let tag_ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT tagId FROM PasteTagEntity WHERE pasteId = ?")?;
            stmt.query_map([paste_data_id], |row| row.get(0))?
                .collect::<Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(SwitchPinOutcome::Updated(tag_ids))
    }

    /// Idempotently binds `paste_tag_id` to `paste_data_id` inside a single `BEGIN IMMEDIATE`
    /// transaction after verifying both a live (non-deleted) paste and an existing tag.
    pub fn bind_paste_tag_checked(
        &self,
        paste_data_id: i64,
        paste_tag_id: i64,
    ) -> Result<TagLinkOutcome> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        if let Some(missing) = check_paste_and_tag_exist(&tx, paste_data_id, paste_tag_id)? {
            return Ok(missing);
        }
        let changed = tx.execute(
            "INSERT OR IGNORE INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)",
            [paste_data_id, paste_tag_id],
        )?;
        tx.commit()?;
        Ok(if changed > 0 {
            TagLinkOutcome::Changed
        } else {
            TagLinkOutcome::AlreadyInState
        })
    }

    /// Idempotently unbinds `paste_tag_id` from `paste_data_id` inside a single `BEGIN IMMEDIATE`
    /// transaction after verifying both a live (non-deleted) paste and an existing tag.
    pub fn unbind_paste_tag_checked(
        &self,
        paste_data_id: i64,
        paste_tag_id: i64,
    ) -> Result<TagLinkOutcome> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        if let Some(missing) = check_paste_and_tag_exist(&tx, paste_data_id, paste_tag_id)? {
            return Ok(missing);
        }
        let changed = tx.execute(
            "DELETE FROM PasteTagEntity WHERE pasteId = ? AND tagId = ?",
            [paste_data_id, paste_tag_id],
        )?;
        tx.commit()?;
        Ok(if changed > 0 {
            TagLinkOutcome::Changed
        } else {
            TagLinkOutcome::AlreadyInState
        })
    }

    /// Kotlin `getPasteTagsBlock`: the ids of the tags linked to the paste.
    pub fn get_paste_tags(&self, paste_data_id: i64) -> Result<Vec<i64>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare("SELECT tagId FROM PasteTagEntity WHERE pasteId = ?")?;
        statement
            .query_map([paste_data_id], |row| row.get(0))?
            .collect()
    }

    /// Links every paste to every tag; existing links are kept.
    pub fn add_tags_to_pastes(&self, paste_data_ids: &[i64], paste_tag_ids: &[i64]) -> Result<()> {
        if paste_data_ids.is_empty() || paste_tag_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        for paste_id in paste_data_ids {
            for tag_id in paste_tag_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)",
                    [paste_id, tag_id],
                )?;
            }
        }
        tx.commit()
    }

    /// Returns the subset of `paste_data_ids` that have at least one tag linked.
    pub fn get_tagged_paste_ids(&self, paste_data_ids: &[i64]) -> Result<HashSet<i64>> {
        if paste_data_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(&format!(
            "SELECT DISTINCT pasteId\nFROM PasteTagEntity\nWHERE pasteId IN {}",
            in_list(1, paste_data_ids.len())
        ))?;
        statement
            .query_map(params_from_iter(paste_data_ids), |row| row.get(0))?
            .collect()
    }

    /// How many of the given pastes each tag is linked to.
    pub fn count_tags_for_pastes(&self, paste_data_ids: &[i64]) -> Result<HashMap<i64, i32>> {
        if paste_data_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare(&format!(
            "SELECT tagId, COUNT(*) AS pasteCount\nFROM PasteTagEntity\nWHERE pasteId IN {}\nGROUP BY tagId",
            in_list(1, paste_data_ids.len())
        ))?;
        statement
            .query_map(params_from_iter(paste_data_ids), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect()
    }

    /// Kotlin `deletePasteTagBlock`: unlinks the tag's pastes, then deletes it.
    pub fn delete_paste_tag(&self, id: i64) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute("DELETE FROM PasteTagEntity WHERE tagId = ?", [id])?;
        tx.execute("DELETE FROM TagEntity WHERE id = ?", [id])?;
        tx.commit()
    }
}

fn check_paste_and_tag_exist(
    conn: &Connection,
    paste_data_id: i64,
    paste_tag_id: i64,
) -> Result<Option<TagLinkOutcome>> {
    let paste_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM PasteDataEntity WHERE id = ? AND pasteState != ?)",
        params![paste_data_id, paste_state::DELETED],
        |row| row.get(0),
    )?;
    if !paste_exists {
        return Ok(Some(TagLinkOutcome::PasteNotFound));
    }
    let tag_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM TagEntity WHERE id = ?)",
        [paste_tag_id],
        |row| row.get(0),
    )?;
    if !tag_exists {
        return Ok(Some(TagLinkOutcome::TagNotFound));
    }
    Ok(None)
}

fn max_sort_order(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT IFNULL(MAX(sortOrder), 0) FROM TagEntity",
        [],
        |row| row.get(0),
    )
}

/// Ports of the tag cases of Kotlin `PasteDaoTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::paste::paste_dao::test_support::insert_text;

    fn setup() -> (Arc<Database>, SqlPasteTagDao) {
        let database = Arc::new(Database::open_in_memory().unwrap());
        (database.clone(), SqlPasteTagDao::new(database))
    }

    fn tag(dao: &SqlPasteTagDao, id: i64) -> Option<PasteTag> {
        dao.get_all_tags().unwrap().into_iter().find(|t| t.id == id)
    }

    #[test]
    fn create_places_tags_after_the_last_one() {
        let (_, dao) = setup();
        assert_eq!(dao.get_max_sort_order().unwrap(), 0);
        let first = dao.create_paste_tag("important", 0xFF0000).unwrap();
        let second = dao.create_paste_tag("work", 0x00FF00).unwrap();
        assert!(first > 0);
        assert_eq!(tag(&dao, first).unwrap().sort_order, 1);
        assert_eq!(tag(&dao, second).unwrap().sort_order, 2);
        assert_eq!(dao.get_max_sort_order().unwrap(), 2);
    }

    #[test]
    fn update_name_and_color() {
        let (_, dao) = setup();
        let id = dao.create_paste_tag("old_name", 0xFF0000).unwrap();
        dao.update_paste_tag_name(id, "new_name").unwrap();
        dao.update_paste_tag_color(id, 0x00FF00).unwrap();
        let tag = tag(&dao, id).unwrap();
        assert_eq!((tag.name.as_str(), tag.color), ("new_name", 0x00FF00));
    }

    #[test]
    fn sort_order_follows_the_given_order() {
        let (_, dao) = setup();
        let a = dao.create_paste_tag("a", 0).unwrap();
        let b = dao.create_paste_tag("b", 0).unwrap();
        let c = dao.create_paste_tag("c", 0).unwrap();

        dao.update_paste_tags_sort_order(&[c, a, b]).unwrap();
        let ids: Vec<i64> = dao.get_all_tags().unwrap().iter().map(|t| t.id).collect();
        assert_eq!(ids, [c, a, b]);

        // An empty list is a no-op.
        dao.update_paste_tags_sort_order(&[]).unwrap();
        let ids: Vec<i64> = dao.get_all_tags().unwrap().iter().map(|t| t.id).collect();
        assert_eq!(ids, [c, a, b]);
    }

    #[test]
    fn switch_pin_toggles_the_link() {
        let (database, dao) = setup();
        let paste_id = insert_text(&database, "hello world");
        let tag_id = dao.create_paste_tag("tag1", 0xFF0000).unwrap();

        assert!(!dao.get_paste_tags(paste_id).unwrap().contains(&tag_id));
        dao.switch_pin_paste_tag(paste_id, tag_id).unwrap();
        assert!(dao.get_paste_tags(paste_id).unwrap().contains(&tag_id));
        dao.switch_pin_paste_tag(paste_id, tag_id).unwrap();
        assert!(!dao.get_paste_tags(paste_id).unwrap().contains(&tag_id));
    }

    #[test]
    fn delete_removes_the_tag_and_its_links() {
        let (database, dao) = setup();
        let paste_id = insert_text(&database, "hello world");
        let tag_id = dao.create_paste_tag("to_delete", 0xFF0000).unwrap();
        dao.switch_pin_paste_tag(paste_id, tag_id).unwrap();

        dao.delete_paste_tag(tag_id).unwrap();

        assert_eq!(tag(&dao, tag_id), None);
        assert!(dao.get_paste_tags(paste_id).unwrap().is_empty());
    }

    #[test]
    fn add_tags_keeps_existing_links_and_counts_per_tag() {
        let (database, dao) = setup();
        let p1 = insert_text(&database, "one");
        let p2 = insert_text(&database, "two");
        let a = dao.create_paste_tag("a", 0).unwrap();
        let b = dao.create_paste_tag("b", 0).unwrap();
        dao.switch_pin_paste_tag(p1, a).unwrap();

        dao.add_tags_to_pastes(&[p1, p2], &[a, b]).unwrap();
        dao.add_tags_to_pastes(&[], &[a]).unwrap();

        assert_eq!(
            dao.count_tags_for_pastes(&[p1, p2]).unwrap(),
            HashMap::from([(a, 2), (b, 2)])
        );
        assert_eq!(
            dao.count_tags_for_pastes(&[p2]).unwrap(),
            HashMap::from([(a, 1), (b, 1)])
        );
        assert!(dao.count_tags_for_pastes(&[]).unwrap().is_empty());
        assert_eq!(
            dao.get_tagged_paste_ids(&[p1, p2]).unwrap(),
            HashSet::from([p1, p2])
        );
        let p3 = insert_text(&database, "three");
        assert_eq!(
            dao.get_tagged_paste_ids(&[p1, p3]).unwrap(),
            HashSet::from([p1])
        );
        assert!(dao.get_tagged_paste_ids(&[]).unwrap().is_empty());
    }

    #[test]
    fn bind_and_unbind_checked_validate_entities_and_are_idempotent() {
        let (database, dao) = setup();
        let paste_id = insert_text(&database, "tagged content");
        let tag_id = dao.create_paste_tag("Favorite", 0xFF0000).unwrap();

        assert_eq!(
            dao.bind_paste_tag_checked(999_999, tag_id).unwrap(),
            TagLinkOutcome::PasteNotFound
        );
        assert_eq!(
            dao.bind_paste_tag_checked(paste_id, 999_999).unwrap(),
            TagLinkOutcome::TagNotFound
        );
        assert_eq!(
            dao.bind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::Changed
        );
        assert_eq!(
            dao.bind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::AlreadyInState
        );
        assert_eq!(dao.get_paste_tags(paste_id).unwrap(), vec![tag_id]);

        assert_eq!(
            dao.unbind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::Changed
        );
        assert_eq!(
            dao.unbind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::AlreadyInState
        );
        assert!(dao.get_paste_tags(paste_id).unwrap().is_empty());

        // Soft-deleted pastes cannot be tagged or untagged.
        database
            .write_connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteState = ? WHERE id = ?",
                params![paste_state::DELETED, paste_id],
            )
            .unwrap();
        assert_eq!(
            dao.bind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::PasteNotFound
        );
        assert_eq!(
            dao.unbind_paste_tag_checked(paste_id, tag_id).unwrap(),
            TagLinkOutcome::PasteNotFound
        );
        assert!(dao.get_paste_tags(paste_id).unwrap().is_empty());
    }
}
