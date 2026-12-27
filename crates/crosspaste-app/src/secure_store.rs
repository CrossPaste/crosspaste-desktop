//! Port of the desktop `*SecureStoreFactory` classes: load this device's `SecureKeyPair` from
//! `encrypt/secure.data`, or generate and save a new one.
//!
//! The file is protected per platform, as in Kotlin:
//! - macOS: AES-256-CBC with a key kept in the login keychain (`secure_data`).
//! - Windows: DPAPI, current user.
//! - Linux: plain bytes, readable by the owner only.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use zeroize::Zeroizing;

use crate::persist::OneFilePersist;

pub const SECURE_DATA_FILE_NAME: &str = "secure.data";
pub const TLS_IDENTITY_FILE_NAME: &str = "tls-identity.data";

/// Kotlin: `AppFileType.ENCRYPT`.
pub fn encrypt_dir(user_dir: &Path) -> PathBuf {
    user_dir.join("encrypt")
}

/// How `secure.data` is protected on this platform.
pub trait Protector: Send + Sync {
    /// `Ok(None)` when the data cannot be recovered on this machine (no key, wrong key); like
    /// Kotlin, a new identity is then generated. `Err` when the key store could not be asked at
    /// all (for example, access was denied); startup then stops and leaves the file alone, so a
    /// recoverable identity is never replaced.
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>>;

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>>;
}

/// An unreadable or undecodable file is moved aside to `secure.data.corrupt` (Kotlin deletes
/// it) and a new key pair is generated, which forces peers to re-pair.
pub fn load_or_create(
    persist: &OneFilePersist,
    protector: &dyn Protector,
) -> io::Result<SecureKeyPair> {
    load_or_create_protected(
        persist,
        protector,
        "secureKeyPair",
        SecureKeyPair::from_bytes,
        SecureKeyPair::generate,
        |key_pair| Zeroizing::new(key_pair.to_bytes()),
    )
}

/// Loads this device's long-lived self-signed TLS identity from `encrypt/tls-identity.data`,
/// or generates and protects a fresh one using the same platform [`Protector`] as `secure.data`.
/// Corrupt or unrecoverable files are quarantined to `tls-identity.data.corrupt`; platform key
/// store errors (such as keychain access denied) fail startup without modifying disk.
pub fn load_or_create_tls_identity(
    persist: &OneFilePersist,
    protector: &dyn Protector,
) -> io::Result<TlsIdentity> {
    load_or_create_protected(
        persist,
        protector,
        "tlsIdentity",
        TlsIdentity::from_bytes,
        TlsIdentity::generate,
        TlsIdentity::to_bytes,
    )
}

pub(crate) fn acquire_identity_lock(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("failed to create the parent of {}: {e}", path.display()),
            )
        })?;
    }
    let mut lock_name = path.as_os_str().to_os_string();
    lock_name.push(".lock");
    let lock_path = PathBuf::from(lock_name);
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&lock_path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("failed to open lock file {}: {e}", lock_path.display()),
        )
    })?;
    file.lock().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("failed to lock {}: {e}", lock_path.display()),
        )
    })?;
    Ok(file)
}

fn load_or_create_protected<T, E: std::fmt::Display>(
    persist: &OneFilePersist,
    protector: &dyn Protector,
    label: &str,
    decode: impl FnOnce(&[u8]) -> Result<T, E>,
    generate: impl FnOnce() -> T,
    encode: impl FnOnce(&T) -> Zeroizing<Vec<u8>>,
) -> io::Result<T> {
    // Serialize load/quarantine/create across processes (for example, the long-lived service
    // starting concurrently with lock-free CLI commands `pair` / `send-file`). Keep the lock
    // file in place across unlocks to avoid inode-unlink races.
    let _lock = acquire_identity_lock(persist.path())?;

    if persist.exists() {
        tracing::info!("Found {label} encrypt file");
        let data = Zeroizing::new(fs::read(persist.path()).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("failed to read {}: {e}", persist.path().display()),
            )
        })?);
        match protector.unprotect(&data)? {
            Some(plain) => {
                let plain = Zeroizing::new(plain);
                match decode(&plain) {
                    Ok(value) => return Ok(value),
                    Err(e) => tracing::error!("Failed to decode {label}: {e}"),
                }
            }
            None => tracing::error!("Failed to decrypt {label}"),
        }
        if let Some(backup) = persist.quarantine()? {
            tracing::warn!("Moved {label} encrypt file to {}", backup.display());
        }
    } else {
        tracing::info!("Not found {label} encrypt file");
    }

    tracing::info!("Generate {label}");
    let value = generate();
    let encoded = encode(&value);
    let protected = Zeroizing::new(protector.protect(&encoded)?);
    persist.save_private_bytes(&protected)?;
    Ok(value)
}

/// The protector for this platform, wrapped in an `Arc` for shared services such as
/// [`crate::account::FileCloudContentKeyStore`].
pub fn platform_protector_arc(app_instance_id: &str) -> io::Result<Arc<dyn Protector>> {
    platform_protector(app_instance_id).map(Arc::from)
}

/// The protector for this platform.
pub fn platform_protector(app_instance_id: &str) -> io::Result<Box<dyn Protector>> {
    #[cfg(target_os = "macos")]
    {
        let account = crate::paths::home_dir_name()?;
        Ok(Box::new(keychain::KeychainProtector::new(
            app_instance_id,
            account,
            keychain::SystemKeychain,
        )))
    }
    #[cfg(windows)]
    {
        let _ = app_instance_id;
        Ok(Box::new(DpapiProtector))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = app_instance_id;
        Ok(Box::new(PlainProtector))
    }
}

/// Linux: Kotlin stores the key pair unencrypted, relying on file permissions.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
pub struct PlainProtector;

impl Protector for PlainProtector {
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(Some(data.to_vec()))
    }

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        Ok(data.to_vec())
    }
}

#[cfg(windows)]
struct DpapiProtector;

#[cfg(windows)]
impl Protector for DpapiProtector {
    /// DPAPI failing means another user or machine encrypted the file; Kotlin regenerates.
    fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
        match crosspaste_platform::dpapi::unprotect(data) {
            Ok(plain) => Ok(Some(plain)),
            Err(e) => {
                tracing::error!("DPAPI decryption failed: {e}");
                Ok(None)
            }
        }
    }

    fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        crosspaste_platform::dpapi::protect(data)
    }
}

/// macOS: the AES key for `secure.data` lives in the keychain as item
/// `crosspaste-<AppEnv>-<appInstanceId>` with the home directory name as the account.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod keychain {
    use std::io;

    use crosspaste_crypto::secure_data;

    use super::Protector;

    /// Seam over the system keychain so the lookup rules can be tested anywhere.
    pub trait Keychain: Send + Sync {
        /// `Ok(None)` only when the item does not exist.
        fn get(&self, service: &str, account: &str) -> io::Result<Option<String>>;
        /// `Ok(false)` when the item already exists; it is left unchanged.
        fn add(&self, service: &str, account: &str, password: &str) -> io::Result<bool>;
    }

    #[cfg(target_os = "macos")]
    pub struct SystemKeychain;

    #[cfg(target_os = "macos")]
    impl Keychain for SystemKeychain {
        fn get(&self, service: &str, account: &str) -> io::Result<Option<String>> {
            crosspaste_platform::keychain::get_password(service, account)
        }

        fn add(&self, service: &str, account: &str, password: &str) -> io::Result<bool> {
            crosspaste_platform::keychain::add_password(service, account, password)
        }
    }

    pub fn service(app_env: &str, app_instance_id: &str) -> String {
        format!("crosspaste-{app_env}-{app_instance_id}")
    }

    pub struct KeychainProtector<K> {
        /// Tried in order when decrypting.
        read_services: Vec<String>,
        /// The only item this app ever writes.
        write_service: String,
        account: String,
        keychain: K,
    }

    impl<K: Keychain> KeychainProtector<K> {
        /// Release builds use the `PRODUCTION` item, like the installed Kotlin app. Debug builds
        /// read `.dev-data`, a snapshot of production data, so they try the `PRODUCTION` item
        /// first, but only ever write `DEVELOPMENT`: a debug build must never replace the
        /// installed app's key. (Kotlin development builds on the same machine share the
        /// appInstanceId and may already own that `DEVELOPMENT` item; it is reused, not replaced.)
        pub fn new(app_instance_id: &str, account: String, keychain: K) -> Self {
            let production = service("PRODUCTION", app_instance_id);
            let (read_services, write_service) = if cfg!(debug_assertions) {
                let development = service("DEVELOPMENT", app_instance_id);
                (vec![production, development.clone()], development)
            } else {
                (vec![production.clone()], production)
            };
            Self {
                read_services,
                write_service,
                account,
                keychain,
            }
        }

        fn password(&self, service: &str) -> io::Result<Option<String>> {
            let password = self.keychain.get(service, &self.account)?;
            if password.is_some() {
                tracing::info!("Found password in keychain by {service} {}", self.account);
            }
            Ok(password)
        }

        /// Called when the write item was missing. Another process may add it between that read
        /// and this add; the add then fails as a duplicate and both use the stored key.
        fn create_key(&self) -> io::Result<secure_data::AesKey> {
            tracing::info!(
                "Not found password in keychain by {} {}",
                self.write_service,
                self.account
            );
            let key = secure_data::generate_key();
            let password = secure_data::key_to_string(&key);
            if self
                .keychain
                .add(&self.write_service, &self.account, &password)?
            {
                return Ok(key);
            }
            match self.password(&self.write_service)? {
                Some(password) => parse_key(&self.write_service, &password),
                None => Err(io::Error::other(format!(
                    "keychain item {} exists but cannot be found",
                    self.write_service
                ))),
            }
        }
    }

    fn parse_key(service: &str, password: &str) -> io::Result<secure_data::AesKey> {
        secure_data::key_from_string(password).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("keychain item {service} holds an {e}"),
            )
        })
    }

    impl<K: Keychain> Protector for KeychainProtector<K> {
        /// A service that cannot be read does not stop the search, but if no service decrypts
        /// the data, that failure is returned rather than `None`: the item might hold the key.
        fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
            let mut failure = None;
            for service in &self.read_services {
                let password = match self.password(service) {
                    Ok(Some(password)) => password,
                    Ok(None) => continue,
                    Err(e) => {
                        tracing::warn!("{e}");
                        failure = Some(e);
                        continue;
                    }
                };
                let decrypted = parse_key(service, &password)
                    .and_then(|key| secure_data::decrypt(&key, data).map_err(io::Error::other));
                match decrypted {
                    Ok(plain) => return Ok(Some(plain)),
                    Err(e) => tracing::warn!("Decrypt secureKeyPair with {service}: {e}"),
                }
            }
            failure.map_or(Ok(None), Err)
        }

        /// Reuses the stored key, as Kotlin does. An item holding an invalid key is an error, as
        /// in Kotlin (`stringToSecretKey` throws); it is never overwritten.
        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            let key = match self.password(&self.write_service)? {
                Some(password) => parse_key(&self.write_service, &password)?,
                None => self.create_key()?,
            };
            Ok(secure_data::encrypt(&key, data))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use crosspaste_crypto::secure_data;

    use super::keychain::{Keychain, KeychainProtector, service};
    use super::*;

    struct Failing;

    impl Protector for Failing {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Err(io::Error::other("access denied"))
        }

        fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
            Err(io::Error::other("access denied"))
        }
    }

    struct Unrecoverable;

    impl Protector for Unrecoverable {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            Ok(data.to_vec())
        }
    }

    fn persist(dir: &Path) -> OneFilePersist {
        OneFilePersist::new(encrypt_dir(dir).join(SECURE_DATA_FILE_NAME))
    }

    fn tls_persist(dir: &Path) -> OneFilePersist {
        OneFilePersist::new(encrypt_dir(dir).join(TLS_IDENTITY_FILE_NAME))
    }

    #[test]
    fn tls_identity_first_start_generates_and_second_start_reuses_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let persist = tls_persist(dir.path());

        let first = load_or_create_tls_identity(&persist, &PlainProtector).unwrap();
        let second = load_or_create_tls_identity(&persist, &PlainProtector).unwrap();

        assert_eq!(second.spki_sha256(), first.spki_sha256());
        assert_eq!(second.certificate_der(), first.certificate_der());
        assert_eq!(
            second.private_key_pkcs8_der(),
            first.private_key_pkcs8_der()
        );
    }

    #[test]
    fn corrupt_tls_identity_is_quarantined_and_replaced_while_key_store_error_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let persist = tls_persist(dir.path());
        persist.save_bytes(b"corrupt tls identity").unwrap();

        // Key store denial stops startup and leaves the file untouched.
        assert!(load_or_create_tls_identity(&persist, &Failing).is_err());
        assert_eq!(fs::read(persist.path()).unwrap(), b"corrupt tls identity");
        assert!(
            !encrypt_dir(dir.path())
                .join("tls-identity.data.corrupt")
                .exists()
        );

        // Undecodable decrypted bytes are quarantined and replaced with a valid identity.
        let fresh = load_or_create_tls_identity(&persist, &PlainProtector).unwrap();
        assert_eq!(
            fs::read(encrypt_dir(dir.path()).join("tls-identity.data.corrupt")).unwrap(),
            b"corrupt tls identity"
        );
        let reloaded = load_or_create_tls_identity(&persist, &PlainProtector).unwrap();
        assert_eq!(reloaded.spki_sha256(), fresh.spki_sha256());
    }

    #[test]
    fn concurrent_tls_identity_initialization_converges_on_one_fingerprint() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        struct SlowPlainProtector {
            protect_calls: Arc<AtomicUsize>,
        }

        impl Protector for SlowPlainProtector {
            fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
                Ok(Some(data.to_vec()))
            }

            fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
                self.protect_calls.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                Ok(data.to_vec())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let workers = 4;
        let barrier = Arc::new(Barrier::new(workers));
        let protect_calls = Arc::new(AtomicUsize::new(0));

        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let path = dir.path().to_path_buf();
                let barrier = barrier.clone();
                let protect_calls = protect_calls.clone();
                std::thread::spawn(move || {
                    let persist = tls_persist(&path);
                    let protector = SlowPlainProtector { protect_calls };
                    barrier.wait();
                    load_or_create_tls_identity(&persist, &protector).unwrap()
                })
            })
            .collect();

        let identities: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let persisted =
            load_or_create_tls_identity(&tls_persist(dir.path()), &PlainProtector).unwrap();

        assert_eq!(protect_calls.load(Ordering::SeqCst), 1);
        for identity in &identities {
            assert_eq!(identity.spki_sha256(), persisted.spki_sha256());
            assert_eq!(identity.certificate_der(), persisted.certificate_der());
        }
    }

    #[test]
    fn first_start_generates_and_second_start_loads() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());

        let first = load_or_create(&persist, &PlainProtector).unwrap();
        let second = load_or_create(&persist, &PlainProtector).unwrap();

        assert_eq!(second.to_bytes(), first.to_bytes());
        assert_eq!(fs::read(persist.path()).unwrap(), first.to_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        load_or_create(&persist, &PlainProtector).unwrap();
        let mode = fs::metadata(persist.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn decrypted_but_undecodable_file_is_quarantined_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        persist.save_bytes(b"garbage").unwrap();

        let key_pair = load_or_create(&persist, &PlainProtector).unwrap();

        assert_eq!(fs::read(persist.path()).unwrap(), key_pair.to_bytes());
        let backup = encrypt_dir(dir.path()).join("secure.data.corrupt");
        assert_eq!(fs::read(backup).unwrap(), b"garbage");
    }

    #[test]
    fn unrecoverable_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        let old = SecureKeyPair::generate().to_bytes();
        persist.save_bytes(&old).unwrap();

        let key_pair = load_or_create(&persist, &Unrecoverable).unwrap();

        assert_ne!(key_pair.to_bytes(), old);
    }

    #[test]
    fn key_store_failure_stops_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());
        persist.save_bytes(b"protected").unwrap();

        assert!(load_or_create(&persist, &Failing).is_err());
        assert_eq!(fs::read(persist.path()).unwrap(), b"protected");
    }

    /// Protects fine but cannot store anything, like a keychain write failure.
    struct FailingWrite;

    impl Protector for FailingWrite {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
            Err(io::Error::other("keychain write failed"))
        }
    }

    #[test]
    fn failed_protect_saves_nothing_and_the_next_start_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let persist = persist(dir.path());

        assert!(load_or_create(&persist, &FailingWrite).is_err());
        assert!(!persist.exists());

        let key_pair = load_or_create(&persist, &PlainProtector).unwrap();
        assert_eq!(fs::read(persist.path()).unwrap(), key_pair.to_bytes());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stores_the_key_pair_unencrypted() {
        let protector = platform_protector("id").unwrap();
        assert_eq!(protector.protect(b"key pair").unwrap(), b"key pair");
        assert_eq!(
            protector.unprotect(b"key pair").unwrap().unwrap(),
            b"key pair"
        );
    }

    #[derive(Default)]
    struct FakeKeychain {
        items: Mutex<HashMap<String, String>>,
        denied: Vec<String>,
        /// Simulates another process adding this item between our read and our add.
        added_by_another: Option<(String, String)>,
    }

    impl Keychain for &FakeKeychain {
        fn get(&self, service: &str, _: &str) -> io::Result<Option<String>> {
            if self.denied.iter().any(|d| d == service) {
                return Err(io::Error::other("denied"));
            }
            Ok(self.items.lock().unwrap().get(service).cloned())
        }

        fn add(&self, service: &str, _: &str, password: &str) -> io::Result<bool> {
            if self.denied.iter().any(|d| d == service) {
                return Err(io::Error::other("denied"));
            }
            let mut items = self.items.lock().unwrap();
            if let Some((other_service, other_password)) = &self.added_by_another
                && other_service == service
            {
                items.insert(service.to_string(), other_password.clone());
            }
            if items.contains_key(service) {
                return Ok(false);
            }
            items.insert(service.to_string(), password.to_string());
            Ok(true)
        }
    }

    fn write_service() -> String {
        let env = if cfg!(debug_assertions) {
            "DEVELOPMENT"
        } else {
            "PRODUCTION"
        };
        service(env, "id")
    }

    fn stored_key(keychain: &FakeKeychain, service: &str) -> secure_data::AesKey {
        let key = secure_data::generate_key();
        keychain
            .items
            .lock()
            .unwrap()
            .insert(service.to_string(), secure_data::key_to_string(&key));
        key
    }

    #[test]
    fn keychain_creates_a_key_once_and_reuses_it() {
        let keychain = FakeKeychain::default();
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        let first = protector.protect(b"key pair").unwrap();
        let password = keychain.items.lock().unwrap()[&write_service()].clone();
        let second = protector.protect(b"key pair").unwrap();

        assert_eq!(keychain.items.lock().unwrap()[&write_service()], password);
        assert_eq!(keychain.items.lock().unwrap().len(), 1);
        assert_eq!(protector.unprotect(&first).unwrap().unwrap(), b"key pair");
        assert_eq!(protector.unprotect(&second).unwrap().unwrap(), b"key pair");
    }

    #[test]
    fn concurrent_creator_converges_on_the_stored_key() {
        let winner = secure_data::generate_key();
        let keychain = FakeKeychain {
            added_by_another: Some((write_service(), secure_data::key_to_string(&winner))),
            ..Default::default()
        };
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        let data = protector.protect(b"key pair").unwrap();

        assert_eq!(secure_data::decrypt(&winner, &data).unwrap(), b"key pair");
    }

    #[test]
    fn keychain_without_the_item_is_unrecoverable() {
        let keychain = FakeKeychain::default();
        let protector = KeychainProtector::new("id", "user".into(), &keychain);
        assert_eq!(protector.unprotect(&[0; 48]).unwrap(), None);
    }

    #[test]
    fn invalid_stored_key_is_an_error_and_is_kept() {
        let keychain = FakeKeychain::default();
        keychain
            .items
            .lock()
            .unwrap()
            .insert(write_service(), "not a key".into());
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        assert_eq!(protector.unprotect(&[0; 48]).unwrap(), None);
        assert!(protector.protect(b"x").is_err());
        assert_eq!(
            keychain.items.lock().unwrap()[&write_service()],
            "not a key"
        );
    }

    #[test]
    fn keychain_access_denied_is_an_error() {
        let keychain = FakeKeychain {
            denied: vec![service("PRODUCTION", "id"), service("DEVELOPMENT", "id")],
            ..Default::default()
        };
        let protector = KeychainProtector::new("id", "user".into(), &keychain);
        assert!(protector.unprotect(&[0; 48]).is_err());
        assert!(protector.protect(b"x").is_err());
        assert!(keychain.items.lock().unwrap().is_empty());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_falls_back_to_development_when_production_is_denied() {
        let keychain = FakeKeychain {
            denied: vec![service("PRODUCTION", "id")],
            ..Default::default()
        };
        let key = stored_key(&keychain, &service("DEVELOPMENT", "id"));
        let data = secure_data::encrypt(&key, b"debug key pair");
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        assert_eq!(
            protector.unprotect(&data).unwrap().unwrap(),
            b"debug key pair"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_build_reads_production_but_never_writes_it() {
        let keychain = FakeKeychain::default();
        let production = service("PRODUCTION", "id");
        let key = stored_key(&keychain, &production);
        let password = keychain.items.lock().unwrap()[&production].clone();
        let data = secure_data::encrypt(&key, b"installed app key pair");
        let protector = KeychainProtector::new("id", "user".into(), &keychain);

        assert_eq!(
            protector.unprotect(&data).unwrap().unwrap(),
            b"installed app key pair"
        );
        protector.protect(b"new key pair").unwrap();

        assert_eq!(keychain.items.lock().unwrap()[&production], password);
        assert!(
            keychain
                .items
                .lock()
                .unwrap()
                .contains_key(&service("DEVELOPMENT", "id"))
        );
    }
}
