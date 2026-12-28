//! Port of Kotlin `db/plugin/PluginStateDao.kt` (`PluginDatabase.sq`): which local plugin
//! versions the user enabled, keyed by manifest id. The manifests themselves are never
//! modified.

use std::sync::Arc;

use rusqlite::{Result, TransactionBehavior, params};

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
    pub const SOURCE_OFFICIAL: &'static str = "official";
}

/// Persisted runtime and capabilities granted by the user when enabling a plugin version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginApprovalRecord {
    pub id: String,
    pub version: String,
    pub runtime: String,
    pub capabilities: Vec<String>,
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

    pub fn get_all_approvals(&self) -> Result<Vec<PluginApprovalRecord>> {
        let conn = self.database.read_connection()?;
        let mut statement =
            conn.prepare("SELECT id, version, runtime, capabilities FROM PluginApprovalEntity")?;
        statement
            .query_map([], |row| {
                let raw_caps: String = row.get(3)?;
                let capabilities = serde_json::from_str(&raw_caps).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        3,
                        rusqlite::types::Type::Text,
                        Box::new(err),
                    )
                })?;
                Ok(PluginApprovalRecord {
                    id: row.get(0)?,
                    version: row.get(1)?,
                    runtime: row.get(2)?,
                    capabilities,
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

    /// Atomically updates `PluginStateEntity` together with `PluginApprovalEntity`.
    /// Passing `Some(approval)` persists the approved runtime/capabilities; passing `None`
    /// clears any stored approval row for `state.id`.
    pub fn upsert_with_approval(
        &self,
        state: &PluginState,
        approval: Option<&PluginApprovalRecord>,
    ) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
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
        match approval {
            Some(record) => {
                let encoded_caps = serde_json::to_string(&record.capabilities)
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
                tx.execute(
                    "INSERT INTO PluginApprovalEntity(id, version, runtime, capabilities)
VALUES (?, ?, ?, ?)
ON CONFLICT(id) DO UPDATE SET
    version = excluded.version,
    runtime = excluded.runtime,
    capabilities = excluded.capabilities",
                    params![record.id, record.version, record.runtime, encoded_caps],
                )?;
            }
            None => {
                tx.execute(
                    "DELETE FROM PluginApprovalEntity WHERE id = ?",
                    params![state.id],
                )?;
            }
        }
        tx.commit()
    }

    /// Atomically removes both `PluginStateEntity` and `PluginApprovalEntity` rows for `id`.
    pub fn delete_by_id(&self, id: &str) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM PluginApprovalEntity WHERE id = ?", params![id])?;
        tx.execute("DELETE FROM PluginStateEntity WHERE id = ?", params![id])?;
        tx.commit()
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

    #[test]
    fn upsert_with_approval_persists_and_clears_atomically() {
        let dao = PluginStateDao::new(Arc::new(Database::open_in_memory().unwrap()));
        let approval = PluginApprovalRecord {
            id: "com.example.p".into(),
            version: "1.0.0".into(),
            runtime: "service".into(),
            capabilities: vec!["devices.read".into()],
        };
        dao.upsert_with_approval(
            &state("1.0.0", true, PluginState::SOURCE_LOCAL, 1),
            Some(&approval),
        )
        .unwrap();
        assert_eq!(dao.get_all_approvals().unwrap(), [approval]);

        dao.upsert_with_approval(&state("1.0.0", false, PluginState::SOURCE_LOCAL, 2), None)
            .unwrap();
        assert!(dao.get_all_approvals().unwrap().is_empty());
    }
}
