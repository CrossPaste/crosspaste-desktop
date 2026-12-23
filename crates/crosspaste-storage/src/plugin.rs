//! Port of Kotlin `db/plugin/PluginStateDao.kt` (`PluginDatabase.sq`): which local plugin
//! versions the user enabled, keyed by manifest id. The manifests themselves are never
//! modified.

use std::sync::Arc;

use rusqlite::{Result, params};

use crate::Database;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginState {
    pub id: String,
    pub version: String,
    pub enabled: bool,
    pub source: String,
    pub installed_at: i64,
}

impl PluginState {
    pub const SOURCE_LOCAL: &'static str = "local";
}

pub struct PluginStateDao {
    database: Arc<Database>,
}

impl PluginStateDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn get_all(&self) -> Result<Vec<PluginState>> {
        let conn = self.database.read_connection()?;
        let mut statement = conn.prepare("SELECT * FROM PluginStateEntity")?;
        statement
            .query_map([], |row| {
                Ok(PluginState {
                    id: row.get(0)?,
                    version: row.get(1)?,
                    enabled: row.get(2)?,
                    source: row.get(3)?,
                    installed_at: row.get(4)?,
                })
            })?
            .collect()
    }

    /// Inserts the state, or updates version and enabled while keeping the original source and
    /// install time.
    pub fn upsert(&self, state: &PluginState) -> Result<()> {
        self.database.write_connection().execute(
            "INSERT INTO PluginStateEntity(id, version, enabled, source, installedAt)
VALUES (?, ?, ?, ?, ?)
ON CONFLICT(id) DO UPDATE SET version = excluded.version, enabled = excluded.enabled",
            params![
                state.id,
                state.version,
                state.enabled,
                state.source,
                state.installed_at
            ],
        )?;
        Ok(())
    }
}

/// Port of Kotlin `PluginStateDaoTest` (its migration case is in `schema`).
#[cfg(test)]
mod tests {
    use super::*;

    fn state(version: &str, enabled: bool, source: &str, installed_at: i64) -> PluginState {
        PluginState {
            id: "com.example.p".into(),
            version: version.into(),
            enabled,
            source: source.into(),
            installed_at,
        }
    }

    #[test]
    fn upsert_keeps_the_original_source_and_install_time() {
        let dao = PluginStateDao::new(Arc::new(Database::open_in_memory().unwrap()));

        dao.upsert(&state("1.0.0", true, PluginState::SOURCE_LOCAL, 1))
            .unwrap();
        assert_eq!(dao.get_all().unwrap(), [state("1.0.0", true, "local", 1)]);

        dao.upsert(&state("1.1.0", false, "market", 2)).unwrap();
        assert_eq!(dao.get_all().unwrap(), [state("1.1.0", false, "local", 1)]);
    }
}
