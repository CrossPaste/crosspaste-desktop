//! Startup steps that run before any service (Kotlin `CrossPaste.bootstrap` and
//! `DesktopBootstrap.preClassLoad`): user directory, optional single-instance lock,
//! identity, app config, data dir, and the device key pair. For long-lived runs
//! (`--headless`, later the GUI), [`bootstrap_single_instance`] acquires `app.lock`
//! before touching `.metadata`, `appConfig.json`, `secure.data`, or the platform key store.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::app_lock::AppLock;
use crate::config::{self, AppConfig, LEGACY_CONFIG_FILE_NAME};
use crate::device;
use crate::metadata::{self, METADATA_FILE_NAME};
use crate::paths;
use crate::persist::OneFilePersist;
use crate::pid_file;
use crate::secure_store::{self, Protector, SECURE_DATA_FILE_NAME, TLS_IDENTITY_FILE_NAME};
use crate::state::AppState;
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

/// What startup resolved.
pub struct Bootstrap {
    pub user_dir: PathBuf,
    pub data_dir: PathBuf,
    pub app_instance_id: String,
    pub secure_key_pair: SecureKeyPair,
    pub tls_identity: TlsIdentity,
    /// Structured `config.json` (v2), loaded/migrated once at startup.
    pub config: AppConfig,
    /// Separated internal runtime state (`state.json` v1), loaded/migrated once at startup.
    pub state: AppState,
}

/// Startup failure for [`bootstrap_single_instance`], distinguishing an already-running
/// instance from I/O or key-store errors (GUI exits 0 on conflict; headless exits 1).
#[derive(Debug)]
pub enum BootstrapError {
    AlreadyRunning { running_pid: Option<String> },
    Io(io::Error),
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning {
                running_pid: Some(pid),
            } => write!(
                f,
                "another CrossPaste instance is already running (pid {pid})"
            ),
            Self::AlreadyRunning { running_pid: None } => {
                write!(f, "another CrossPaste instance is already running")
            }
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BootstrapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AlreadyRunning { .. } => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for BootstrapError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Startup result for a long-lived instance that owns the single-instance lock.
///
/// The returned [`AppLock`] must outlive `AppModule` and the database; unpack via
/// [`Self::into_parts`] so the lock is never accidentally dropped early.
pub struct SingleInstanceBootstrap {
    bootstrap: Bootstrap,
    app_lock: AppLock,
    first_launch: bool,
}

impl SingleInstanceBootstrap {
    pub fn from_parts(bootstrap: Bootstrap, app_lock: AppLock, first_launch: bool) -> Self {
        Self {
            bootstrap,
            app_lock,
            first_launch,
        }
    }

    /// Consumes this guard into `(bootstrap, app_lock)`. Keep `app_lock` alive until after
    /// `AppModule::shutdown` and dropping the database.
    pub fn into_parts(self) -> (Bootstrap, AppLock) {
        (self.bootstrap, self.app_lock)
    }

    pub fn first_launch(&self) -> bool {
        self.first_launch
    }
}

/// Bootstraps without acquiring `app.lock`, for short-lived CLI commands (`pair`, `send-file`)
/// that run alongside the long-lived service.
pub fn bootstrap() -> io::Result<Bootstrap> {
    bootstrap_in(
        paths::user_dir()?,
        device::create_app_instance_id,
        secure_store::platform_protector,
        false,
    )
}

/// Acquires `app.lock` before resolving the identity or loading the key pair, so a second
/// instance exits without touching the platform key store or the running instance's files.
pub fn bootstrap_single_instance() -> Result<SingleInstanceBootstrap, BootstrapError> {
    bootstrap_single_instance_in(
        paths::user_dir()?,
        device::create_app_instance_id,
        secure_store::platform_protector,
    )
}

pub(crate) fn bootstrap_single_instance_in(
    user_dir: PathBuf,
    create_id: impl FnOnce() -> io::Result<String>,
    protector: impl FnOnce(&str) -> io::Result<Box<dyn Protector>>,
) -> Result<SingleInstanceBootstrap, BootstrapError> {
    create_dir(&user_dir)?;
    let mut app_lock = AppLock::new(&user_dir);
    let lock_state = app_lock.acquire_lock();
    if !lock_state.acquired_lock {
        return Err(BootstrapError::AlreadyRunning {
            running_pid: pid_file::read_running_pid(&user_dir),
        });
    }
    let bootstrap = bootstrap_in(user_dir, create_id, protector, true)?;
    Ok(SingleInstanceBootstrap {
        bootstrap,
        app_lock,
        first_launch: lock_state.first_launch,
    })
}

/// Same order as Kotlin: the legacy id is migrated before the identity is read, so a
/// recoverable identity is never replaced by a new one.
fn bootstrap_in(
    user_dir: PathBuf,
    create_id: impl FnOnce() -> io::Result<String>,
    protector: impl FnOnce(&str) -> io::Result<Box<dyn Protector>>,
    quarantine_corrupt_config: bool,
) -> io::Result<Bootstrap> {
    create_dir(&user_dir)?;
    let legacy_config_persist = OneFilePersist::new(user_dir.join(LEGACY_CONFIG_FILE_NAME));
    let metadata_persist = OneFilePersist::new(user_dir.join(METADATA_FILE_NAME));

    metadata::migrate_app_instance_id_if_needed(&metadata_persist, &legacy_config_persist)?;
    let app_instance_id = metadata::load_or_create_app_instance_id(&metadata_persist, create_id)?;
    let (app_config, app_state) = if quarantine_corrupt_config {
        config::load_or_migrate_owner(&user_dir)?
    } else {
        config::load_readonly(&user_dir)
    };
    let data_dir = paths::data_dir(&paths::storage_root(&user_dir, &app_config));
    create_dir(&data_dir)?;

    // The keychain item is named after the appInstanceId, so it must be resolved first.
    let protector = protector(&app_instance_id)?;
    let secure_persist =
        OneFilePersist::new(secure_store::encrypt_dir(&user_dir).join(SECURE_DATA_FILE_NAME));
    let secure_key_pair = secure_store::load_or_create(&secure_persist, protector.as_ref())?;
    let tls_persist =
        OneFilePersist::new(secure_store::encrypt_dir(&user_dir).join(TLS_IDENTITY_FILE_NAME));
    let tls_identity = secure_store::load_or_create_tls_identity(&tls_persist, protector.as_ref())?;

    tracing::debug!(
        app_instance_id = %app_instance_id,
        user_dir = %user_dir.display(),
        data_dir = %data_dir.display(),
        debug_mode = app_config.general.enable_debug_mode,
        "Bootstrap completed"
    );

    Ok(Bootstrap {
        user_dir,
        data_dir,
        app_instance_id,
        secure_key_pair,
        tls_identity,
        config: app_config,
        state: app_state,
    })
}

fn create_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("failed to create {}: {e}", dir.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generated() -> io::Result<String> {
        Ok("generated-id".to_string())
    }

    fn must_not_generate() -> io::Result<String> {
        panic!("a new identity must not be generated")
    }

    fn plain(_: &str) -> io::Result<Box<dyn Protector>> {
        Ok(Box::new(secure_store::PlainProtector))
    }

    fn write(dir: &Path, name: &str, content: &str) {
        fs::write(dir.join(name), content).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn first_start_creates_the_identity_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("CrossPaste");

        let bootstrap = bootstrap_in(user_dir.clone(), generated, plain, false).unwrap();

        assert_eq!(bootstrap.app_instance_id, "generated-id");
        assert_eq!(
            read(&user_dir, METADATA_FILE_NAME),
            r#"{"appInstanceId":"generated-id"}"#
        );
        assert_eq!(bootstrap.user_dir, user_dir);
        assert_eq!(bootstrap.data_dir, user_dir.join("data"));
        assert!(bootstrap.data_dir.is_dir());
    }

    #[test]
    fn second_start_reuses_the_identity() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        bootstrap_in(user_dir.clone(), generated, plain, false).unwrap();

        let first_key = fs::read(user_dir.join("encrypt").join(SECURE_DATA_FILE_NAME)).unwrap();
        let first_tls = fs::read(user_dir.join("encrypt").join(TLS_IDENTITY_FILE_NAME)).unwrap();
        let second = bootstrap_in(user_dir.clone(), must_not_generate, plain, false).unwrap();

        assert_eq!(second.app_instance_id, "generated-id");
        assert_eq!(second.secure_key_pair.to_bytes(), first_key);
        assert_eq!(
            second.tls_identity.to_bytes().as_slice(),
            first_tls.as_slice()
        );
    }

    #[test]
    fn legacy_config_identity_is_migrated() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(
            &user_dir,
            LEGACY_CONFIG_FILE_NAME,
            r#"{"appInstanceId":"legacy-id","language":"en"}"#,
        );

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain, false).unwrap();

        assert_eq!(bootstrap.app_instance_id, "legacy-id");
        assert_eq!(
            read(&user_dir, METADATA_FILE_NAME),
            r#"{"appInstanceId":"legacy-id"}"#
        );
        // The legacy config file is not rewritten.
        assert_eq!(
            read(&user_dir, LEGACY_CONFIG_FILE_NAME),
            r#"{"appInstanceId":"legacy-id","language":"en"}"#
        );
    }

    #[test]
    fn corrupt_metadata_is_restored_from_the_legacy_config() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(&user_dir, METADATA_FILE_NAME, "{ broken");
        write(
            &user_dir,
            LEGACY_CONFIG_FILE_NAME,
            r#"{"appInstanceId":"legacy-id"}"#,
        );

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain, false).unwrap();

        assert_eq!(bootstrap.app_instance_id, "legacy-id");
        assert_eq!(read(&user_dir, ".metadata.corrupt"), "{ broken");
    }

    #[test]
    fn corrupt_metadata_without_legacy_id_is_quarantined_and_regenerated() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        write(&user_dir, METADATA_FILE_NAME, "{ broken");
        write(&user_dir, LEGACY_CONFIG_FILE_NAME, r#"{"language":"en"}"#);

        let bootstrap = bootstrap_in(user_dir.clone(), generated, plain, false).unwrap();

        assert_eq!(bootstrap.app_instance_id, "generated-id");
        assert_eq!(read(&user_dir, ".metadata.corrupt"), "{ broken");
        let again = bootstrap_in(user_dir, must_not_generate, plain, false).unwrap();
        assert_eq!(again.app_instance_id, "generated-id");
    }

    #[test]
    fn unreadable_metadata_fails_without_touching_the_identity() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        fs::create_dir(user_dir.join(METADATA_FILE_NAME)).unwrap();

        let error = bootstrap_in(user_dir.clone(), must_not_generate, plain, false)
            .err()
            .unwrap();

        assert!(error.to_string().contains(METADATA_FILE_NAME));
        assert!(!user_dir.join(".metadata.corrupt").exists());
    }

    #[test]
    fn unreadable_legacy_config_fails_bootstrap_without_creating_metadata() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().to_path_buf();
        fs::create_dir(user_dir.join(LEGACY_CONFIG_FILE_NAME)).unwrap();

        let error = bootstrap_in(user_dir.clone(), must_not_generate, plain, true)
            .err()
            .unwrap();

        assert!(error.to_string().contains(LEGACY_CONFIG_FILE_NAME));
        assert!(!user_dir.join(METADATA_FILE_NAME).exists());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_keeps_data_in_the_user_dir_despite_a_custom_storage_path() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("user");
        let live = root.path().join("live");
        fs::create_dir(&user_dir).unwrap();
        let config = format!(
            r#"{{"appInstanceId":"id","useDefaultStoragePath":false,"storagePath":"{}"}}"#,
            live.display().to_string().replace('\\', "\\\\")
        );
        write(&user_dir, LEGACY_CONFIG_FILE_NAME, &config);

        let bootstrap = bootstrap_in(user_dir.clone(), must_not_generate, plain, false).unwrap();

        assert_eq!(bootstrap.data_dir, user_dir.join("data"));
        assert!(!live.exists());
    }

    #[test]
    fn single_instance_bootstrap_rejects_second_instance_before_loading_keys() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("CrossPaste");

        let first = bootstrap_single_instance_in(user_dir.clone(), generated, plain).unwrap();
        assert!(first.first_launch());

        let must_not_protect = |_: &str| -> io::Result<Box<dyn Protector>> {
            panic!("key store must not be touched when another instance holds app.lock");
        };
        let error =
            bootstrap_single_instance_in(user_dir.clone(), must_not_generate, must_not_protect)
                .err()
                .unwrap();
        assert!(matches!(
            error,
            BootstrapError::AlreadyRunning { running_pid: None }
        ));

        fs::write(user_dir.join(pid_file::PID_FILE_NAME), "54321\n").unwrap();
        let error = bootstrap_single_instance_in(user_dir, must_not_generate, must_not_protect)
            .err()
            .unwrap();
        assert!(matches!(
            error,
            BootstrapError::AlreadyRunning {
                running_pid: Some(ref pid)
            } if pid == "54321"
        ));
    }

    #[test]
    fn single_instance_bootstrap_releases_lock_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("CrossPaste");
        let failing_protector = |_: &str| -> io::Result<Box<dyn Protector>> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "keychain denied",
            ))
        };

        let error = bootstrap_single_instance_in(user_dir.clone(), generated, failing_protector)
            .err()
            .unwrap();
        assert!(matches!(
            error,
            BootstrapError::Io(ref e) if e.kind() == io::ErrorKind::PermissionDenied
        ));

        let second = bootstrap_single_instance_in(user_dir, must_not_generate, plain).unwrap();
        assert!(!second.first_launch());
        let (bootstrap, _lock) = second.into_parts();
        assert_eq!(bootstrap.app_instance_id, "generated-id");
    }

    #[test]
    fn lock_free_bootstrap_does_not_quarantine_corrupt_config_while_single_instance_does() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("CrossPaste");
        fs::create_dir_all(&user_dir).unwrap();
        write(&user_dir, config::CONFIG_FILE_NAME, "{ broken");

        // Lock-free CLI bootstrap reads defaults without modifying or quarantining disk.
        let cli_boot = bootstrap_in(user_dir.clone(), generated, plain, false).unwrap();
        assert_eq!(cli_boot.config, crate::config::AppConfig::default());
        assert_eq!(read(&user_dir, config::CONFIG_FILE_NAME), "{ broken");
        assert!(!user_dir.join("config.json.corrupt").exists());

        // Single-instance bootstrap owns `app.lock` and quarantines the corrupt file cleanly.
        let single =
            bootstrap_single_instance_in(user_dir.clone(), must_not_generate, plain).unwrap();
        let (boot, _lock) = single.into_parts();
        assert_eq!(boot.config, crate::config::AppConfig::default());
        assert_eq!(read(&user_dir, "config.json.corrupt"), "{ broken");
        let parsed: serde_json::Value =
            serde_json::from_str(&read(&user_dir, config::CONFIG_FILE_NAME)).unwrap();
        assert_eq!(parsed["schemaVersion"], config::CONFIG_SCHEMA_VERSION);
    }
}
