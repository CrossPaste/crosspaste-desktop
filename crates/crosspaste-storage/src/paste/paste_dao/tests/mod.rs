//! Ports of the read, search, size, CRUD, sync, and reclaim cases of Kotlin `PasteDaoTest`.

mod crud;
mod query;
mod reclaim_and_sync;

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::{PasteData, PasteItem, create};
use rusqlite::{OptionalExtension, params};

use super::test_support::{insert, insert_text, text_paste};
use super::{PasteSearch, SqlPasteDao};
use crate::Database;
use crate::paste::SqlPasteTagDao;
use crate::path::UserDataPathProvider;
use crate::task::{PasteTask, SqlTaskDao};

pub(super) struct Fixture {
    pub(super) database: Arc<Database>,
    pub(super) dao: SqlPasteDao,
    pub(super) tags: SqlPasteTagDao,
    #[allow(dead_code)]
    pub(super) storage: tempfile::TempDir,
}

pub(super) fn fixture() -> Fixture {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app_info = AppInfo {
        app_instance_id: "test-instance".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let storage = tempfile::tempdir().unwrap();
    let provider = Arc::new(UserDataPathProvider::new(storage.path().to_path_buf()));
    Fixture {
        dao: SqlPasteDao::new(app_info, database.clone(), provider),
        tags: SqlPasteTagDao::new(database.clone()),
        database,
        storage,
    }
}

impl Fixture {
    pub(super) fn insert(&self, paste: PasteData) -> i64 {
        insert(&self.database, &paste)
    }

    pub(super) fn insert_text(&self, text: &str) -> i64 {
        insert_text(&self.database, text)
    }

    pub(super) fn insert_at(&self, text: &str, create_time: i64) -> i64 {
        self.insert(PasteData {
            create_time,
            ..text_paste(text)
        })
    }

    pub(super) fn insert_with_state(&self, text: &str, paste_state: i32) -> i64 {
        self.insert(PasteData {
            paste_state,
            ..text_paste(text)
        })
    }

    pub(super) fn search(&self, search: PasteSearch) -> Vec<i64> {
        let results = self.dao.search_paste_data(&search).unwrap();
        results.iter().map(|p| p.id).collect()
    }

    pub(super) fn total_changes(&self) -> u64 {
        self.database.connection().total_changes()
    }
}

pub(super) fn all(limit: i64) -> PasteSearch {
    PasteSearch::new(Vec::new(), limit)
}

pub(super) fn terms(terms: &[&str]) -> PasteSearch {
    PasteSearch::new(terms.iter().map(|t| t.to_string()).collect(), 100)
}

pub(super) fn text_item(text: &str) -> PasteItem {
    PasteItem::Text(create::text(vec!["text/plain".into()], text.into(), None))
}

pub(super) fn task(f: &Fixture, task_id: i64) -> PasteTask {
    SqlTaskDao::new(f.database.clone())
        .get_task(task_id)
        .unwrap()
        .unwrap()
}

pub(super) fn reserve_receive(f: &Fixture, app_instance_id: &str, remote_id: i64, local_id: i64) {
    f.database
        .connection()
        .execute(
            "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId) VALUES (?, ?, ?)",
            params![app_instance_id, remote_id, local_id],
        )
        .unwrap();
}

pub(super) fn pending_receives(f: &Fixture) -> Vec<(String, i64)> {
    let conn = f.database.connection();
    let mut statement = conn
        .prepare("SELECT appInstanceId, remotePasteId FROM PastePendingReceiveEntity ORDER BY appInstanceId, remotePasteId")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

pub(super) fn remote_cursor(f: &Fixture, app_instance_id: &str) -> Option<i64> {
    f.database
        .connection()
        .query_row(
            "SELECT remotePasteId FROM PasteRemoteCursorEntity WHERE appInstanceId = ?",
            [app_instance_id],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
}
