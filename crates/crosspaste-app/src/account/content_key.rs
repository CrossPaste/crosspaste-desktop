//! Secure per-account persistence for CrossPaste Cloud content keys
//! (`GET /v1/account/content-key`).
//!
//! Reuses the desktop [`secure_store::Protector`] infrastructure (macOS Keychain AES-256-CBC,
//! Windows DPAPI, Linux `0600` owner-only files via [`OneFilePersist::save_private_bytes`]) to
//! persist `{ keyId, key }` under `<user_dir>/encrypt/cloud_content_key_<sha256(accountId)>.data`.
//!
//! Error-handling invariants:
//! - Construction performs no disk or OS key-store I/O and never fails startup.
//! - Missing, corrupt, or temporarily unreadable entries return `None` from [`CloudContentKeyStore::load`]
//!   (never panicking or blocking startup) so callers transparently fall back to
//!   `GET /v1/account/content-key`.
//! - Sign-out, account deletion, device revocation, and device key rotation actively erase the
//!   account's persisted key file via [`CloudContentKeyStore::delete`].

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_crypto::cloud_envelope::{ALGORITHM, KEY_SIZE_BYTES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::error;
use zeroize::{Zeroize, Zeroizing};

use crate::account::types::ContentKeyResponse;
use crate::concurrency::lock;
use crate::persist::OneFilePersist;
use crate::secure_store::{self, Protector};

const STORED_SCHEMA_VERSION: u32 = 1;
const FILE_PREFIX: &str = "cloud_content_key_";
const FILE_SUFFIX: &str = ".data";

/// Validated per-account AES-256-GCM content key used to encrypt/decrypt `CloudEnvelope` v1/v2.
///
/// Key bytes live inside [`Zeroizing`] and are redacted in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct CloudContentKey {
    pub key_id: String,
    pub algorithm: String,
    key: Zeroizing<[u8; KEY_SIZE_BYTES]>,
    pub created_at: i64,
}

impl CloudContentKey {
    pub const ALGORITHM_AES_256_GCM: &'static str = ALGORITHM;
    pub const KEY_SIZE_BYTES: usize = KEY_SIZE_BYTES;

    pub fn new(
        key_id: impl Into<String>,
        algorithm: impl Into<String>,
        key: [u8; KEY_SIZE_BYTES],
        created_at: i64,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            algorithm: algorithm.into(),
            key: Zeroizing::new(key),
            created_at,
        }
    }

    pub fn key_bytes(&self) -> &[u8; KEY_SIZE_BYTES] {
        &self.key
    }

    pub fn is_valid(&self) -> bool {
        !self.key_id.trim().is_empty()
            && self.algorithm == Self::ALGORITHM_AES_256_GCM
            && self.created_at >= 0
    }

    pub fn to_base64_key(&self) -> Zeroizing<String> {
        Zeroizing::new(base64_encode(self.key.as_slice()))
    }

    /// Parses and validates a `GET /v1/account/content-key` payload, returning `None` on
    /// malformed Base64, wrong key length, unsupported algorithm, or invalid metadata.
    pub fn from_base64(
        key_id: &str,
        algorithm: &str,
        key_base64: &str,
        created_at: i64,
    ) -> Option<Self> {
        if key_id.trim().is_empty() || algorithm != Self::ALGORITHM_AES_256_GCM || created_at < 0 {
            return None;
        }
        let decoded = Zeroizing::new(base64_decode(key_base64.trim()).ok()?);
        let key: [u8; KEY_SIZE_BYTES] = decoded.as_slice().try_into().ok()?;
        Some(Self::new(key_id, algorithm, key, created_at))
    }

    pub fn from_response(response: &ContentKeyResponse) -> Option<Self> {
        Self::from_base64(
            &response.key_id,
            &response.algorithm,
            &response.key,
            response.created_at,
        )
    }
}

impl fmt::Debug for CloudContentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudContentKey")
            .field("key_id", &self.key_id)
            .field("algorithm", &self.algorithm)
            .field("key", &"[REDACTED]")
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredCloudContentKeyPayload {
    schema_version: u32,
    account_id: String,
    key_id: String,
    algorithm: String,
    key: String,
    created_at: i64,
}

impl Drop for StoredCloudContentKeyPayload {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

fn encode_stored_payload(
    account_id: &str,
    content_key: &CloudContentKey,
) -> Result<Zeroizing<Vec<u8>>, String> {
    if account_id.trim().is_empty() || !content_key.is_valid() {
        return Err("invalid account_id or CloudContentKey".to_owned());
    }
    let key_b64 = content_key.to_base64_key();
    let payload = StoredCloudContentKeyPayload {
        schema_version: STORED_SCHEMA_VERSION,
        account_id: account_id.to_owned(),
        key_id: content_key.key_id.clone(),
        algorithm: content_key.algorithm.clone(),
        key: key_b64.as_str().to_owned(),
        created_at: content_key.created_at,
    };
    serde_json::to_vec(&payload)
        .map(Zeroizing::new)
        .map_err(|err| err.to_string())
}

fn decode_stored_payload(expected_account_id: &str, bytes: &[u8]) -> Option<CloudContentKey> {
    if expected_account_id.trim().is_empty() || bytes.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let payload: StoredCloudContentKeyPayload = serde_json::from_str(text).ok()?;
    if payload.schema_version != STORED_SCHEMA_VERSION || payload.account_id != expected_account_id
    {
        return None;
    }
    CloudContentKey::from_base64(
        &payload.key_id,
        &payload.algorithm,
        &payload.key,
        payload.created_at,
    )
}

/// Platform-backed secure persistence seam for per-account [`CloudContentKey`] values.
///
/// Implementations must never panic or block startup: read/write failures log at `error` level
/// and degrade safely to `None` / `false`.
pub trait CloudContentKeyStore: Send + Sync {
    /// Loads the persisted content key for `account_id`, or `None` if absent, corrupt, or
    /// unreadable.
    fn load(&self, account_id: &str) -> Option<CloudContentKey>;

    /// Persists `content_key` for `account_id` best-effort. Returns `true` when durably written.
    fn save(&self, account_id: &str, content_key: &CloudContentKey) -> bool;

    /// Actively erases any persisted content key for `account_id`. Idempotent when absent.
    fn delete(&self, account_id: &str) -> bool;
}

/// Production desktop [`CloudContentKeyStore`] reusing [`secure_store::Protector`] (macOS
/// Keychain / Windows DPAPI / Linux `0600` private files) inside `<user_dir>/encrypt/`.
pub struct FileCloudContentKeyStore {
    encrypt_dir: PathBuf,
    protector: Result<Arc<dyn Protector>, String>,
    io_lock: Mutex<()>,
}

impl FileCloudContentKeyStore {
    /// Builds a store rooted at `<user_dir>/encrypt/` using the current OS's
    /// [`secure_store::platform_protector_arc`]. Performs no disk or OS key-store I/O and never
    /// fails startup: if constructing the platform protector fails, operations log and degrade
    /// cleanly to remote re-fetching.
    pub fn for_user_dir(user_dir: &Path, app_instance_id: &str) -> Self {
        let protector =
            secure_store::platform_protector_arc(app_instance_id).map_err(|err| err.to_string());
        if let Err(ref err) = protector {
            error!(
                error = %err,
                "Failed to initialize platform protector for CloudContentKeyStore; will re-fetch content keys from server"
            );
        }
        Self {
            encrypt_dir: secure_store::encrypt_dir(user_dir),
            protector,
            io_lock: Mutex::new(()),
        }
    }

    /// Builds a store with an explicit `encrypt_dir` and [`Protector`] (for deterministic tests).
    pub fn with_protector(encrypt_dir: PathBuf, protector: Arc<dyn Protector>) -> Self {
        Self {
            encrypt_dir,
            protector: Ok(protector),
            io_lock: Mutex::new(()),
        }
    }

    pub fn file_path_for(&self, account_id: &str) -> PathBuf {
        self.encrypt_dir.join(file_name_for(account_id.trim()))
    }
}

impl CloudContentKeyStore for FileCloudContentKeyStore {
    fn load(&self, account_id: &str) -> Option<CloudContentKey> {
        let normalized = account_id.trim();
        if normalized.is_empty() {
            return None;
        }
        let protector = match &self.protector {
            Ok(protector) => protector,
            Err(err) => {
                error!(error = %err, "CloudContentKeyStore protector unavailable on load; treating as missing");
                return None;
            }
        };

        let _guard = lock(&self.io_lock);
        let path = self.encrypt_dir.join(file_name_for(normalized));
        if !path.exists() {
            return None;
        }
        let _file_lock = match secure_store::acquire_identity_lock(&path) {
            Ok(file) => file,
            Err(err) => {
                error!(error = %err, path = %path.display(), "Failed to lock cloud content key file; treating as missing");
                return None;
            }
        };
        let data = match fs::read(&path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(err) => {
                error!(error = %err, path = %path.display(), "Failed to read cloud content key file; treating as missing");
                return None;
            }
        };

        match protector.unprotect(&data) {
            Ok(Some(plain)) => {
                let plain = Zeroizing::new(plain);
                if let Some(key) = decode_stored_payload(normalized, &plain) {
                    return Some(key);
                }
                error!(
                    path = %path.display(),
                    "Corrupt cloud content key payload on disk; removing and treating as missing"
                );
                remove_file_if_exists(&path);
                None
            }
            Ok(None) => {
                error!(
                    path = %path.display(),
                    "Unrecoverable cloud content key file on disk; removing and treating as missing"
                );
                remove_file_if_exists(&path);
                None
            }
            Err(err) => {
                // Transient key-store refusal (e.g. locked macOS Keychain): preserve the file on
                // disk and let the caller fall back to `GET /v1/account/content-key`.
                error!(
                    error = %err,
                    path = %path.display(),
                    "Platform key store unavailable while reading cloud content key; falling back to remote fetch"
                );
                None
            }
        }
    }

    fn save(&self, account_id: &str, content_key: &CloudContentKey) -> bool {
        let normalized = account_id.trim();
        if normalized.is_empty() || !content_key.is_valid() {
            error!("Refusing to save invalid CloudContentKey");
            return false;
        }
        let protector = match &self.protector {
            Ok(protector) => protector,
            Err(err) => {
                error!(error = %err, "CloudContentKeyStore protector unavailable on save");
                return false;
            }
        };
        let encoded = match encode_stored_payload(normalized, content_key) {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(error = %err, "Failed to encode CloudContentKey payload");
                return false;
            }
        };

        let _guard = lock(&self.io_lock);
        let path = self.encrypt_dir.join(file_name_for(normalized));
        let _file_lock = match secure_store::acquire_identity_lock(&path) {
            Ok(file) => file,
            Err(err) => {
                error!(error = %err, path = %path.display(), "Failed to lock cloud content key file for save");
                return false;
            }
        };
        let protected = match protector.protect(&encoded) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(err) => {
                error!(error = %err, path = %path.display(), "Failed to protect cloud content key");
                return false;
            }
        };
        if let Err(err) = OneFilePersist::new(&path).save_private_bytes(&protected) {
            error!(error = %err, path = %path.display(), "Failed to persist cloud content key file");
            return false;
        }
        true
    }

    fn delete(&self, account_id: &str) -> bool {
        let normalized = account_id.trim();
        if normalized.is_empty() {
            return false;
        }
        let _guard = lock(&self.io_lock);
        let path = self.encrypt_dir.join(file_name_for(normalized));
        if !path.exists() {
            return true;
        }
        let _file_lock = secure_store::acquire_identity_lock(&path).ok();
        match fs::remove_file(&path) {
            Ok(()) => true,
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err) => {
                error!(error = %err, path = %path.display(), "Failed to delete cloud content key file");
                false
            }
        }
    }
}

/// Thread-safe in-memory [`CloudContentKeyStore`] used in unit tests and fallback paths.
#[derive(Default)]
pub struct InMemoryCloudContentKeyStore {
    keys: Mutex<HashMap<String, CloudContentKey>>,
}

impl CloudContentKeyStore for InMemoryCloudContentKeyStore {
    fn load(&self, account_id: &str) -> Option<CloudContentKey> {
        let normalized = account_id.trim();
        if normalized.is_empty() {
            return None;
        }
        lock(&self.keys).get(normalized).cloned()
    }

    fn save(&self, account_id: &str, content_key: &CloudContentKey) -> bool {
        let normalized = account_id.trim();
        if normalized.is_empty() || !content_key.is_valid() {
            return false;
        }
        lock(&self.keys).insert(normalized.to_owned(), content_key.clone());
        true
    }

    fn delete(&self, account_id: &str) -> bool {
        let normalized = account_id.trim();
        if normalized.is_empty() {
            return false;
        }
        lock(&self.keys).remove(normalized);
        true
    }
}

fn file_name_for(normalized_account_id: &str) -> String {
    let digest = Sha256::digest(normalized_account_id.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(digest.len() * 2);
    for &b in &digest {
        hex.push(HEX[(b >> 4) as usize] as char);
        hex.push(HEX[(b & 0x0f) as usize] as char);
    }
    format!("{FILE_PREFIX}{hex}{FILE_SUFFIX}")
}

fn remove_file_if_exists(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        error!(error = %err, path = %path.display(), "Failed to clean up corrupt cloud content key file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secure_store::PlainProtector;

    struct XorProtector(u8);

    impl Protector for XorProtector {
        fn unprotect(&self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Ok(Some(data.iter().map(|b| b ^ self.0).collect()))
        }

        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            Ok(data.iter().map(|b| b ^ self.0).collect())
        }
    }

    struct UnrecoverableProtector;

    impl Protector for UnrecoverableProtector {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn protect(&self, data: &[u8]) -> io::Result<Vec<u8>> {
            Ok(data.to_vec())
        }
    }

    struct DeniedProtector;

    impl Protector for DeniedProtector {
        fn unprotect(&self, _: &[u8]) -> io::Result<Option<Vec<u8>>> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "keychain locked",
            ))
        }

        fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "keychain locked",
            ))
        }
    }

    fn sample_key(key_id: &str, seed: u8) -> CloudContentKey {
        let mut bytes = [0u8; KEY_SIZE_BYTES];
        for (i, slot) in bytes.iter_mut().enumerate() {
            *slot = seed.wrapping_add(i as u8);
        }
        CloudContentKey::new(key_id, ALGORITHM, bytes, 1_766_716_800)
    }

    #[test]
    fn cloud_content_key_validates_and_redacts_debug() {
        let key = sample_key("ck_01", 0x10);
        assert!(key.is_valid());
        let b64 = key.to_base64_key();
        let parsed = CloudContentKey::from_base64("ck_01", ALGORITHM, &b64, 1_766_716_800).unwrap();
        assert_eq!(parsed, key);

        let debug = format!("{key:?}");
        assert!(debug.contains("ck_01"), "{debug}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
        assert!(!debug.contains(b64.as_str()), "{debug}");

        assert!(CloudContentKey::from_base64("", ALGORITHM, &b64, 0).is_none());
        assert!(CloudContentKey::from_base64("ck_01", "AES-128-GCM", &b64, 0).is_none());
        assert!(CloudContentKey::from_base64("ck_01", ALGORITHM, "AAAA", 0).is_none());
        assert!(CloudContentKey::from_base64("ck_01", ALGORITHM, "not-base64!", 0).is_none());
        assert!(CloudContentKey::from_base64("ck_01", ALGORITHM, &b64, -1).is_none());
    }

    #[test]
    fn file_store_round_trips_protects_isolates_accounts_and_deletes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileCloudContentKeyStore::with_protector(
            dir.path().join("encrypt"),
            Arc::new(XorProtector(0x5A)),
        );

        let key_a = sample_key("ck_a", 1);
        let key_b = sample_key("ck_b", 2);

        assert_eq!(store.load("acc-a"), None);
        assert!(store.save("acc-a", &key_a));
        assert!(store.save("acc-b", &key_b));

        // On-disk bytes must be transformed by the Protector (never plaintext JSON).
        let path_a = store.file_path_for("acc-a");
        let on_disk = fs::read(&path_a).unwrap();
        assert!(
            !on_disk.windows(4).any(|w| w == b"ck_a"),
            "protector must wrap on-disk payload"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path_a).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Reload through a fresh store instance simulating restart.
        let reloaded = FileCloudContentKeyStore::with_protector(
            dir.path().join("encrypt"),
            Arc::new(XorProtector(0x5A)),
        );
        assert_eq!(reloaded.load("acc-a"), Some(key_a));
        assert_eq!(reloaded.load("acc-b"), Some(key_b.clone()));

        // Cross-account file swap is rejected by bound accountId check and cleaned up.
        let path_b = reloaded.file_path_for("acc-b");
        fs::copy(&path_b, &path_a).unwrap();
        assert_eq!(reloaded.load("acc-a"), None);
        assert!(!path_a.exists());
        assert_eq!(reloaded.load("acc-b"), Some(key_b));

        // Delete removes file and is idempotent when already absent.
        assert!(reloaded.delete("acc-b"));
        assert!(!path_b.exists());
        assert_eq!(reloaded.load("acc-b"), None);
        assert!(reloaded.delete("acc-b"));
    }

    #[test]
    fn corrupt_and_unrecoverable_files_return_none_and_clean_up_while_denied_preserves_file() {
        let dir = tempfile::tempdir().unwrap();
        let encrypt_dir = dir.path().join("encrypt");
        let plain_store =
            FileCloudContentKeyStore::with_protector(encrypt_dir.clone(), Arc::new(PlainProtector));

        // 1. Corrupt bytes on disk -> returns None, removes corrupt file, never panics.
        let path = plain_store.file_path_for("acc-corrupt");
        fs::create_dir_all(&encrypt_dir).unwrap();
        fs::write(&path, b"{not valid json").unwrap();
        assert_eq!(plain_store.load("acc-corrupt"), None);
        assert!(!path.exists());

        // 2. Unrecoverable key (e.g. rotated machine keychain) -> returns None and cleans file.
        let key = sample_key("ck_1", 9);
        assert!(plain_store.save("acc-unrec", &key));
        let unrec_store = FileCloudContentKeyStore::with_protector(
            encrypt_dir.clone(),
            Arc::new(UnrecoverableProtector),
        );
        assert_eq!(unrec_store.load("acc-unrec"), None);
        assert!(!unrec_store.file_path_for("acc-unrec").exists());

        // 3. Transient keychain denial -> returns None without deleting the recoverable file!
        assert!(plain_store.save("acc-denied", &key));
        let denied_path = plain_store.file_path_for("acc-denied");
        let denied_store = FileCloudContentKeyStore::with_protector(
            encrypt_dir.clone(),
            Arc::new(DeniedProtector),
        );
        assert_eq!(denied_store.load("acc-denied"), None);
        assert!(denied_path.exists());
        assert!(!denied_store.save("acc-denied", &key));
        // Once keychain unlocks, the preserved file loads cleanly.
        assert_eq!(plain_store.load("acc-denied"), Some(key));
    }

    #[test]
    fn path_traversal_account_ids_stay_strictly_inside_encrypt_dir() {
        let dir = tempfile::tempdir().unwrap();
        let encrypt_dir = dir.path().join("encrypt");
        let store =
            FileCloudContentKeyStore::with_protector(encrypt_dir.clone(), Arc::new(PlainProtector));
        let evil_account = "../../etc/passwd";
        let path = store.file_path_for(evil_account);
        assert_eq!(path.parent(), Some(encrypt_dir.as_path()));
        let key = sample_key("ck_safe", 3);
        assert!(store.save(evil_account, &key));
        assert_eq!(store.load(evil_account), Some(key));
    }
}
