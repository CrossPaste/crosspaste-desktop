//! Port of Kotlin `SqlSecureDao` (`SecureDatabase.sq`): trusted peers' crypt public keys and
//! Protocol v4 per-peer TLS SPKI pins / anti-downgrade ratchet state, by `appInstanceId`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::types::Type;
use rusqlite::{OptionalExtension, Result, Row, params};

use crate::Database;
use crate::database::immediate;

/// Baseline transport protocol version before a peer has ratcheted to Protocol v4 mTLS.
pub const DEFAULT_MIN_TRANSPORT_VERSION: i32 = 3;

/// Byte length of a SHA-256 SubjectPublicKeyInfo fingerprint.
pub const SPKI_SHA256_LEN: usize = 32;

/// Persisted Protocol v4 transport security metadata for a paired peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTransportSecurity {
    pub app_instance_id: String,
    pub pinned_spki_sha256: Option<[u8; SPKI_SHA256_LEN]>,
    pub min_transport_version: i32,
    pub updated_at: i64,
}

pub struct SqlSecureDao {
    database: Arc<Database>,
    /// Monotonic counter incremented under the SQLite connection lock whenever `CryptPublicKey`
    /// membership mutates, so `SecureStore` caches sharing the same DAO never serve stale data.
    crypt_key_generation: AtomicU64,
}

impl SqlSecureDao {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            database,
            crypt_key_generation: AtomicU64::new(0),
        }
    }

    /// Returns the current `CryptPublicKey` mutation generation.
    pub fn crypt_key_generation(&self) -> u64 {
        self.crypt_key_generation.load(Ordering::Acquire)
    }

    pub fn save_crypt_public_key(&self, app_instance_id: &str, serialized: &[u8]) -> Result<()> {
        let conn = self.database.write_connection();
        conn.execute(
            "INSERT OR REPLACE INTO CryptPublicKey(appInstanceId, serialized)\nVALUES (?, ?)",
            params![app_instance_id, serialized],
        )?;
        self.crypt_key_generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// Persists a peer's crypt public key together with its pinned TLS SPKI SHA-256 fingerprint
    /// and anti-downgrade ratchet in one atomic SQLite transaction.
    pub fn save_crypt_public_key_with_tls_pin(
        &self,
        app_instance_id: &str,
        serialized: &[u8],
        pinned_spki_sha256: &[u8; SPKI_SHA256_LEN],
        min_transport_version: i32,
        updated_at: i64,
    ) -> Result<PeerTransportSecurity> {
        let clamped_version = min_transport_version.max(DEFAULT_MIN_TRANSPORT_VERSION);
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "INSERT OR REPLACE INTO CryptPublicKey(appInstanceId, serialized)\nVALUES (?, ?)",
            params![app_instance_id, serialized],
        )?;
        tx.execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(appInstanceId) DO UPDATE SET
                 pinnedSpkiSha256 = excluded.pinnedSpkiSha256,
                 minTransportVersion = MAX(PeerTransportSecurity.minTransportVersion, excluded.minTransportVersion),
                 updatedAt = excluded.updatedAt",
            params![
                app_instance_id,
                &pinned_spki_sha256[..],
                clamped_version,
                updated_at
            ],
        )?;
        let saved = tx.query_row(
            "SELECT appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt
             FROM PeerTransportSecurity
             WHERE appInstanceId = ?",
            [app_instance_id],
            parse_peer_transport_security,
        )?;
        tx.commit()?;
        self.crypt_key_generation.fetch_add(1, Ordering::AcqRel);
        Ok(saved)
    }

    pub fn exist_crypt_public_key(&self, app_instance_id: &str) -> Result<bool> {
        self.database.read_connection()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM CryptPublicKey WHERE appInstanceId = ?) AS isExist",
            [app_instance_id],
            |row| row.get(0),
        )
    }

    /// Lists all `appInstanceId`s currently present in `CryptPublicKey` together with the matching
    /// mutation generation captured under the SQLite write connection lock.
    ///
    /// Intentionally uses `write_connection()` so the row snapshot and `crypt_key_generation`
    /// cannot diverge under concurrent `CryptPublicKey` writes.
    pub fn list_crypt_public_key_ids_with_generation(&self) -> Result<(Vec<String>, u64)> {
        let conn = self.database.write_connection();
        let mut stmt = conn.prepare("SELECT appInstanceId FROM CryptPublicKey")?;
        let ids = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<String>>>()?;
        let generation = self.crypt_key_generation.load(Ordering::Acquire);
        Ok((ids, generation))
    }

    /// Removes the peer's crypt public key together with any pinned TLS certificate and
    /// anti-downgrade ratchet record in one atomic transaction.
    pub fn delete_crypt_public_key(&self, app_instance_id: &str) -> Result<()> {
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "DELETE FROM CryptPublicKey WHERE appInstanceId = ?",
            [app_instance_id],
        )?;
        tx.execute(
            "DELETE FROM PeerTransportSecurity WHERE appInstanceId = ?",
            [app_instance_id],
        )?;
        tx.commit()?;
        self.crypt_key_generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn serialized_public_key(&self, app_instance_id: &str) -> Result<Option<Vec<u8>>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT serialized FROM CryptPublicKey WHERE appInstanceId = ?",
                [app_instance_id],
                |row| row.get(0),
            )
            .optional()
    }

    /// Persists a peer's pinned TLS SPKI SHA-256 fingerprint and ratchets its
    /// `minTransportVersion` monotonically upward (never lowering an already-ratcheted version).
    /// Fails with a SQLite uniqueness error if another `appInstanceId` already pins the same SPKI.
    pub fn save_peer_tls_pin(
        &self,
        app_instance_id: &str,
        pinned_spki_sha256: &[u8; SPKI_SHA256_LEN],
        min_transport_version: i32,
        updated_at: i64,
    ) -> Result<PeerTransportSecurity> {
        let clamped_version = min_transport_version.max(DEFAULT_MIN_TRANSPORT_VERSION);
        let mut conn = self.database.write_connection();
        let tx = immediate(&mut conn)?;
        tx.execute(
            "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(appInstanceId) DO UPDATE SET
                 pinnedSpkiSha256 = excluded.pinnedSpkiSha256,
                 minTransportVersion = MAX(PeerTransportSecurity.minTransportVersion, excluded.minTransportVersion),
                 updatedAt = excluded.updatedAt",
            params![
                app_instance_id,
                &pinned_spki_sha256[..],
                clamped_version,
                updated_at
            ],
        )?;
        let saved = tx.query_row(
            "SELECT appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt
             FROM PeerTransportSecurity
             WHERE appInstanceId = ?",
            [app_instance_id],
            parse_peer_transport_security,
        )?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn get_peer_transport_security(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<PeerTransportSecurity>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt
                 FROM PeerTransportSecurity
                 WHERE appInstanceId = ?",
                [app_instance_id],
                parse_peer_transport_security,
            )
            .optional()
    }

    pub fn list_peer_transport_securities(&self) -> Result<Vec<PeerTransportSecurity>> {
        let conn = self.database.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt
             FROM PeerTransportSecurity",
        )?;
        let rows = stmt.query_map([], parse_peer_transport_security)?;
        rows.collect()
    }

    pub fn find_peer_by_spki_sha256(
        &self,
        spki_sha256: &[u8; SPKI_SHA256_LEN],
    ) -> Result<Option<String>> {
        self.database
            .read_connection()?
            .query_row(
                "SELECT appInstanceId FROM PeerTransportSecurity WHERE pinnedSpkiSha256 = ?",
                [&spki_sha256[..]],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn delete_peer_transport_security(&self, app_instance_id: &str) -> Result<()> {
        self.database.write_connection().execute(
            "DELETE FROM PeerTransportSecurity WHERE appInstanceId = ?",
            [app_instance_id],
        )?;
        Ok(())
    }
}

fn parse_peer_transport_security(row: &Row<'_>) -> Result<PeerTransportSecurity> {
    let app_instance_id: String = row.get(0)?;
    let raw_spki: Option<Vec<u8>> = row.get(1)?;
    let pinned_spki_sha256 = match raw_spki {
        Some(bytes) => {
            let len = bytes.len();
            let array: [u8; SPKI_SHA256_LEN] = bytes.try_into().map_err(|_| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    Type::Blob,
                    format!("invalid pinnedSpkiSha256 length {len}, expected {SPKI_SHA256_LEN}")
                        .into(),
                )
            })?;
            Some(array)
        }
        None => None,
    };
    let min_transport_version: i32 = row.get(2)?;
    let updated_at: i64 = row.get(3)?;
    Ok(PeerTransportSecurity {
        app_instance_id,
        pinned_spki_sha256,
        min_transport_version,
        updated_at,
    })
}

/// Port of Kotlin `SecureDaoTest` plus Protocol v4 `PeerTransportSecurity` tests.
#[cfg(test)]
mod tests {
    use super::*;

    fn dao() -> SqlSecureDao {
        SqlSecureDao::new(Arc::new(Database::open_in_memory().unwrap()))
    }

    #[test]
    fn save_and_retrieve() {
        let dao = dao();
        dao.save_crypt_public_key("test-app-1", &[1, 2, 3, 4, 5])
            .unwrap();
        assert_eq!(
            dao.serialized_public_key("test-app-1").unwrap(),
            Some(vec![1, 2, 3, 4, 5])
        );
    }

    #[test]
    fn save_empty_and_large_keys() {
        let dao = dao();
        dao.save_crypt_public_key("test-empty", &[]).unwrap();
        assert_eq!(
            dao.serialized_public_key("test-empty").unwrap(),
            Some(vec![])
        );

        let large: Vec<u8> = (0..4096).map(|i| i as u8).collect();
        dao.save_crypt_public_key("test-large", &large).unwrap();
        assert_eq!(
            dao.serialized_public_key("test-large").unwrap(),
            Some(large)
        );
    }

    #[test]
    fn save_overwrites_existing_key() {
        let dao = dao();
        dao.save_crypt_public_key("test-overwrite", &[1, 2, 3])
            .unwrap();
        dao.save_crypt_public_key("test-overwrite", &[4, 5, 6, 7])
            .unwrap();
        assert_eq!(
            dao.serialized_public_key("test-overwrite").unwrap(),
            Some(vec![4, 5, 6, 7])
        );
    }

    /// What the database is for: a key saved by one run is read by the next, so a restart
    /// does not forget a paired peer.
    #[test]
    fn keys_survive_reopening_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::DB_NAME);
        let spki = [0x42u8; SPKI_SHA256_LEN];
        {
            let dao = SqlSecureDao::new(Arc::new(Database::open(&path).unwrap()));
            dao.save_crypt_public_key("peer", &[7; 91]).unwrap();
            dao.save_peer_tls_pin("peer", &spki, 4, 1_765_000_000_000)
                .unwrap();
        }

        let dao = SqlSecureDao::new(Arc::new(Database::open(&path).unwrap()));
        assert!(dao.exist_crypt_public_key("peer").unwrap());
        assert_eq!(
            dao.serialized_public_key("peer").unwrap(),
            Some(vec![7; 91])
        );
        assert_eq!(
            dao.get_peer_transport_security("peer").unwrap(),
            Some(PeerTransportSecurity {
                app_instance_id: "peer".into(),
                pinned_spki_sha256: Some(spki),
                min_transport_version: 4,
                updated_at: 1_765_000_000_000,
            })
        );
        assert_eq!(
            dao.find_peer_by_spki_sha256(&spki).unwrap().as_deref(),
            Some("peer")
        );
    }

    #[test]
    fn exists_only_after_save() {
        let dao = dao();
        assert!(!dao.exist_crypt_public_key("test-exists").unwrap());
        dao.save_crypt_public_key("test-exists", &[1, 2, 3])
            .unwrap();
        assert!(dao.exist_crypt_public_key("test-exists").unwrap());
    }

    #[test]
    fn delete_removes_only_that_key_and_its_transport_security() {
        let dao = dao();
        let spki_a = [0xAAu8; SPKI_SHA256_LEN];
        let spki_b = [0xBBu8; SPKI_SHA256_LEN];
        dao.save_crypt_public_key("app-a", &[10]).unwrap();
        dao.save_crypt_public_key("app-b", &[20]).unwrap();
        dao.save_peer_tls_pin("app-a", &spki_a, 4, 100).unwrap();
        dao.save_peer_tls_pin("app-b", &spki_b, 4, 101).unwrap();

        dao.delete_crypt_public_key("app-a").unwrap();
        // Deleting a missing key is not an error.
        dao.delete_crypt_public_key("non-existent-id").unwrap();

        assert!(!dao.exist_crypt_public_key("app-a").unwrap());
        assert_eq!(dao.serialized_public_key("app-a").unwrap(), None);
        assert_eq!(dao.get_peer_transport_security("app-a").unwrap(), None);
        assert_eq!(dao.find_peer_by_spki_sha256(&spki_a).unwrap(), None);

        assert_eq!(dao.serialized_public_key("app-b").unwrap(), Some(vec![20]));
        assert_eq!(
            dao.find_peer_by_spki_sha256(&spki_b).unwrap().as_deref(),
            Some("app-b")
        );
    }

    #[test]
    fn peer_tls_pin_enforces_monotonic_ratchet_and_spki_uniqueness() {
        let dao = dao();
        let spki_1 = [0x11u8; SPKI_SHA256_LEN];
        let spki_2 = [0x22u8; SPKI_SHA256_LEN];

        let saved = dao.save_peer_tls_pin("peer-a", &spki_1, 4, 100).unwrap();
        assert_eq!(saved.min_transport_version, 4);
        assert_eq!(saved.pinned_spki_sha256, Some(spki_1));

        // Another peer cannot claim the same SPKI fingerprint.
        assert!(dao.save_peer_tls_pin("peer-b", &spki_1, 4, 101).is_err());

        // Updating the same peer's SPKI cannot downgrade min_transport_version back to 3.
        let updated = dao.save_peer_tls_pin("peer-a", &spki_2, 3, 200).unwrap();
        assert_eq!(updated.pinned_spki_sha256, Some(spki_2));
        assert_eq!(updated.min_transport_version, 4);
        assert_eq!(updated.updated_at, 200);
        assert_eq!(dao.find_peer_by_spki_sha256(&spki_1).unwrap(), None);
        assert_eq!(
            dao.find_peer_by_spki_sha256(&spki_2).unwrap().as_deref(),
            Some("peer-a")
        );

        // Once old SPKI is released, another peer may bind it cleanly.
        dao.save_peer_tls_pin("peer-b", &spki_1, 4, 201).unwrap();
        assert_eq!(dao.list_peer_transport_securities().unwrap().len(), 2);

        dao.delete_peer_transport_security("peer-a").unwrap();
        assert_eq!(dao.get_peer_transport_security("peer-a").unwrap(), None);
    }

    #[test]
    fn malformed_spki_blob_length_returns_conversion_error() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        db.connection()
            .execute(
                "INSERT INTO PeerTransportSecurity(appInstanceId, pinnedSpkiSha256, minTransportVersion, updatedAt) \
                 VALUES ('bad-peer', ?, 4, 1)",
                [&[1u8, 2, 3][..]],
            )
            .unwrap();
        let dao = SqlSecureDao::new(db);
        assert!(dao.get_peer_transport_security("bad-peer").is_err());
        assert!(dao.list_peer_transport_securities().is_err());
    }
}
