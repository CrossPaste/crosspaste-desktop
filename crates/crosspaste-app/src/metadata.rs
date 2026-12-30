//! Port of `AppMetadata`, `AppMetadataRepository` and `migrateAppInstanceIdIfNeeded`.
//!
//! The metadata file is this device's identity: peers recognize it by `appInstanceId`.
//! Replacing it makes every paired device see a new peer, so only a genuinely absent
//! file may create a new identity. Corrupt content is quarantined first; I/O errors
//! fail startup instead of rotating the identity.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::persist::{OneFilePersist, ReadError};

pub const METADATA_FILE_NAME: &str = ".metadata";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppMetadata {
    pub app_instance_id: String,
}

/// Before `.metadata` existed, `appInstanceId` lived in `appConfig.json`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAppInstanceIdHolder {
    #[serde(default)]
    app_instance_id: String,
}

/// Copies the legacy `appInstanceId` from the config file into `.metadata` when the
/// metadata file is absent, or corrupt while the legacy id is still available.
pub fn migrate_app_instance_id_if_needed(
    metadata: &OneFilePersist,
    legacy_config: &OneFilePersist,
) -> io::Result<()> {
    match metadata.read::<AppMetadata>() {
        Ok(Some(_)) => {}
        Ok(None) => {
            if let Some(legacy_id) = read_legacy_app_instance_id(legacy_config)? {
                metadata.save(&AppMetadata {
                    app_instance_id: legacy_id,
                })?;
            }
        }
        Err(ReadError::Io(e)) => return Err(e),
        Err(ReadError::Corrupt(e)) => {
            let Some(legacy_id) = read_legacy_app_instance_id(legacy_config)? else {
                return Ok(());
            };
            let backup = metadata.quarantine()?;
            tracing::error!(
                "app metadata is corrupt ({e}); backed it up to {} and restored the legacy appInstanceId",
                describe_backup(backup.as_deref())
            );
            metadata.save(&AppMetadata {
                app_instance_id: legacy_id,
            })?;
        }
    }
    Ok(())
}

fn read_legacy_app_instance_id(legacy_config: &OneFilePersist) -> io::Result<Option<String>> {
    match legacy_config.read::<LegacyAppInstanceIdHolder>() {
        Ok(holder) => Ok(holder
            .map(|h| h.app_instance_id)
            .filter(|id| !id.trim().is_empty())),
        Err(ReadError::Io(e)) => {
            tracing::error!(
                "failed to read legacy appInstanceId ({e}); aborting startup so the \
                 device identity is not rotated"
            );
            Err(e)
        }
        Err(ReadError::Corrupt(e)) => {
            tracing::error!(
                "legacy app config is corrupt ({e}); a new appInstanceId will be \
                 generated and this device will appear as a new peer to paired devices"
            );
            Ok(None)
        }
    }
}

fn describe_backup(path: Option<&Path>) -> String {
    path.map(|p| p.display().to_string()).unwrap_or_default()
}

/// Reads the stored identity, or creates one with `create_id` when there is none.
pub fn load_or_create_app_instance_id(
    metadata: &OneFilePersist,
    create_id: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    let existing = match metadata.read::<AppMetadata>() {
        Ok(existing) => existing,
        Err(ReadError::Io(e)) => return Err(e),
        Err(ReadError::Corrupt(e)) => {
            let backup = metadata.quarantine()?;
            tracing::error!(
                "app metadata is corrupt ({e}); backed it up to {} and generating a new \
                 appInstanceId. Previously paired devices will see this device as a new peer.",
                describe_backup(backup.as_deref())
            );
            None
        }
    };
    if let Some(existing) = existing {
        return Ok(existing.app_instance_id);
    }
    let created = AppMetadata {
        app_instance_id: create_id()?,
    };
    metadata.save(&created)?;
    Ok(created.app_instance_id)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn metadata_in(dir: &Path) -> OneFilePersist {
        OneFilePersist::new(dir.join(METADATA_FILE_NAME))
    }

    fn legacy_in(dir: &Path) -> OneFilePersist {
        OneFilePersist::new(dir.join("appConfig.json"))
    }

    fn stored(persist: &OneFilePersist) -> Option<AppMetadata> {
        persist.read().ok().flatten()
    }

    fn metadata(id: &str) -> AppMetadata {
        AppMetadata {
            app_instance_id: id.to_string(),
        }
    }

    fn generated() -> io::Result<String> {
        Ok("generated-id".to_string())
    }

    fn must_not_generate() -> io::Result<String> {
        panic!("a new identity must not be generated")
    }

    // AppMetadataRepositoryTest

    #[test]
    fn missing_file_creates_and_persists_a_new_identity() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        let id = load_or_create_app_instance_id(&persist, generated).unwrap();
        assert_eq!(id, "generated-id");
        assert_eq!(stored(&persist), Some(metadata("generated-id")));
        assert_eq!(
            fs::read_to_string(persist.path()).unwrap(),
            r#"{"appInstanceId":"generated-id"}"#
        );
    }

    #[test]
    fn existing_valid_file_is_reused_without_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        persist.save(&metadata("stored-id")).unwrap();
        for _ in 0..2 {
            let id = load_or_create_app_instance_id(&persist, must_not_generate).unwrap();
            assert_eq!(id, "stored-id");
        }
    }

    #[test]
    fn corrupt_file_is_quarantined_before_a_new_identity_is_generated() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        persist.save_bytes(b"{ not valid json").unwrap();

        let id = load_or_create_app_instance_id(&persist, generated).unwrap();

        assert_eq!(id, "generated-id");
        let backup = dir.path().join(".metadata.corrupt");
        assert_eq!(fs::read_to_string(backup).unwrap(), "{ not valid json");
        assert_eq!(stored(&persist), Some(metadata("generated-id")));
    }

    #[test]
    fn missing_app_instance_id_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        persist.save_bytes(br#"{"other":1}"#).unwrap();
        let id = load_or_create_app_instance_id(&persist, generated).unwrap();
        assert_eq!(id, "generated-id");
        assert!(dir.path().join(".metadata.corrupt").exists());
    }

    #[test]
    fn quarantine_failure_propagates_instead_of_rotating_the_identity() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        persist.save_bytes(b"{ not valid json").unwrap();
        // A non-empty directory at the backup path makes the rename fail.
        let backup = dir.path().join(".metadata.corrupt");
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("occupant"), "keep").unwrap();

        assert!(load_or_create_app_instance_id(&persist, must_not_generate).is_err());
        assert_eq!(
            fs::read_to_string(persist.path()).unwrap(),
            "{ not valid json"
        );
    }

    #[test]
    fn read_io_error_fails_instead_of_rotating_the_identity() {
        let dir = tempfile::tempdir().unwrap();
        // A directory at the metadata path: it exists, but reading it fails.
        let path = dir.path().join(METADATA_FILE_NAME);
        fs::create_dir(&path).unwrap();
        let persist = OneFilePersist::new(&path);

        assert!(load_or_create_app_instance_id(&persist, must_not_generate).is_err());
        assert!(!dir.path().join(".metadata.corrupt").exists());
        assert!(path.is_dir());
    }

    #[test]
    fn machine_id_read_failure_fails_instead_of_creating_an_identity() {
        let dir = tempfile::tempdir().unwrap();
        let persist = metadata_in(dir.path());
        let failing = || Err(io::Error::other("unreadable machine id"));
        assert!(load_or_create_app_instance_id(&persist, failing).is_err());
        assert!(!persist.exists());
    }

    // DesktopAppMetadataMigrationTest

    #[test]
    fn migrates_legacy_app_instance_id_when_metadata_file_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        legacy
            .save_bytes(br#"{"appInstanceId":"legacy-id","language":"en"}"#)
            .unwrap();

        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();

        assert_eq!(stored(&metadata_persist), Some(metadata("legacy-id")));
    }

    #[test]
    fn does_nothing_when_neither_metadata_nor_legacy_config_exists() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();
        assert!(!metadata_persist.exists());
    }

    #[test]
    fn blank_legacy_id_is_not_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        legacy.save_bytes(br#"{"appInstanceId":"  "}"#).unwrap();
        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();
        assert!(!metadata_persist.exists());
    }

    #[test]
    fn corrupt_legacy_config_is_not_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        legacy.save_bytes(b"{ broken").unwrap();
        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();
        assert!(!metadata_persist.exists());
    }

    #[test]
    fn does_not_touch_an_existing_valid_metadata_file() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        metadata_persist.save(&metadata("current-id")).unwrap();
        legacy
            .save_bytes(br#"{"appInstanceId":"legacy-id"}"#)
            .unwrap();

        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();

        assert_eq!(stored(&metadata_persist), Some(metadata("current-id")));
    }

    #[test]
    fn restores_legacy_identity_when_metadata_is_corrupt_and_legacy_id_exists() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        metadata_persist.save_bytes(b"{ not valid json").unwrap();
        legacy
            .save_bytes(br#"{"appInstanceId":"legacy-id"}"#)
            .unwrap();

        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();

        assert_eq!(stored(&metadata_persist), Some(metadata("legacy-id")));
        assert_eq!(
            fs::read_to_string(dir.path().join(".metadata.corrupt")).unwrap(),
            "{ not valid json"
        );
    }

    #[test]
    fn leaves_corrupt_metadata_untouched_when_there_is_no_legacy_id() {
        let dir = tempfile::tempdir().unwrap();
        let (metadata_persist, legacy) = (metadata_in(dir.path()), legacy_in(dir.path()));
        metadata_persist.save_bytes(b"{ not valid json").unwrap();

        migrate_app_instance_id_if_needed(&metadata_persist, &legacy).unwrap();

        assert_eq!(
            fs::read_to_string(metadata_persist.path()).unwrap(),
            "{ not valid json"
        );
    }

    #[test]
    fn legacy_config_read_io_error_fails_without_creating_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let metadata_persist = metadata_in(dir.path());
        // A directory at appConfig.json triggers a portable ReadError::Io on every OS.
        let legacy_path = dir.path().join("appConfig.json");
        fs::create_dir(&legacy_path).unwrap();
        let legacy = OneFilePersist::new(&legacy_path);

        assert!(migrate_app_instance_id_if_needed(&metadata_persist, &legacy).is_err());
        assert!(!metadata_persist.exists());
    }

    #[test]
    fn legacy_config_read_io_error_fails_without_touching_corrupt_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let metadata_persist = metadata_in(dir.path());
        metadata_persist.save_bytes(b"{ not valid json").unwrap();
        let legacy_path = dir.path().join("appConfig.json");
        fs::create_dir(&legacy_path).unwrap();
        let legacy = OneFilePersist::new(&legacy_path);

        assert!(migrate_app_instance_id_if_needed(&metadata_persist, &legacy).is_err());
        assert_eq!(
            fs::read_to_string(metadata_persist.path()).unwrap(),
            "{ not valid json"
        );
        assert!(!dir.path().join(".metadata.corrupt").exists());
    }
}
