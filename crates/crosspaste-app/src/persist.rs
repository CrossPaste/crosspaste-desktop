//! Atomic file persistence primitives (`OneFilePersist` and `AtomicJsonFile`).
//!
//! All writes follow the crash-safe replacement protocol:
//! 1. Write full bytes to a unique same-directory temp file (`create_new`, `0600` on Unix when
//!    private).
//! 2. `flush` + `sync_all` (`F_FULLFSYNC` on macOS, `fsync` on Linux, `FlushFileBuffers` on
//!    Windows).
//! 3. Atomically rename into place (with bounded retry on Windows sharing/access conflicts) and
//!    `fsync` the parent directory on Unix.
//!
//! [`AtomicJsonFile`] builds on this primitive to add in-process + cross-process locking
//! (`<name>.lock` via `std::fs::File::lock`), transactional read-modify-write updates, and
//! automatic `<name>.bak` fallback when a primary file is corrupt.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Monotonic counter combined with PID and timestamp so concurrent writers never collide on temp
/// file names even within the same clock tick.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Retry backoff schedule for transient Windows file-replace sharing conflicts
/// (`ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`).
#[cfg(any(windows, test))]
const RENAME_RETRY_BACKOFF_MS: [u64; 6] = [5, 10, 20, 40, 80, 100];

/// Why a read produced no value.
#[derive(Debug)]
pub enum ReadError {
    /// The file could not be read. May be transient; never treat it as corruption.
    Io(io::Error),
    /// The file was read but does not decode. Kotlin: `SerializationException`.
    Corrupt(serde_json::Error),
}

pub struct OneFilePersist {
    path: PathBuf,
}

impl OneFilePersist {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// `Ok(None)` when the file does not exist.
    pub fn read<T: DeserializeOwned>(&self) -> Result<Option<T>, ReadError> {
        read_json_file(&self.path)
    }

    pub fn save<T: Serialize>(&self, value: &T) -> io::Result<()> {
        let json = serde_json::to_vec(value).map_err(io::Error::other)?;
        self.save_bytes(&json)
    }

    /// Writes to a same-directory temp file, flushes and syncs to disk, then renames it into
    /// place so a crash or a full disk never leaves a truncated file at the target path.
    pub fn save_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        write_bytes_atomically(&self.path, bytes, false)
    }

    /// Like [`Self::save_bytes`], but on Unix the file is readable by its owner only (0600)
    /// from the moment it is created.
    pub fn save_private_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        write_bytes_atomically(&self.path, bytes, true)
    }

    /// Moves the file aside to `<name>.corrupt`, replacing an older backup.
    /// Returns the backup path, or `None` when there was no file.
    pub fn quarantine(&self) -> io::Result<Option<PathBuf>> {
        quarantine_file(&self.path)
    }
}

/// Outcome of loading a primary file through [`AtomicJsonFile::load_or_recover_or_reset`].
#[derive(Debug)]
pub enum LoadOrResetOutcome<T> {
    /// Primary file existed and decoded cleanly.
    Loaded(T),
    /// Neither primary nor `.bak` existed on disk.
    Missing,
    /// Primary was corrupt or missing, and a valid `.bak` was restored cleanly.
    RecoveredFromBackup {
        value: T,
        corrupt_backup: Option<PathBuf>,
        reason: String,
    },
    /// Primary (or sole `.bak` when primary was missing) was corrupt with no valid backup;
    /// corrupt artifacts were quarantined and clean default bytes were written atomically under
    /// the same lock.
    ResetToDefault {
        value: T,
        corrupt_backup: Option<PathBuf>,
        reason: String,
    },
}

/// Outcome of loading a primary file through [`AtomicJsonFile::load_or_recover`].
#[derive(Debug)]
pub enum LoadOutcome<T> {
    /// Primary file existed and decoded cleanly.
    Loaded(T),
    /// Neither primary nor backup existed on disk.
    Missing,
    /// Primary was corrupt or missing, and a valid `.bak` was restored cleanly.
    RecoveredFromBackup {
        value: T,
        corrupt_backup: Option<PathBuf>,
        reason: String,
    },
    /// Primary was corrupt and no valid `.bak` was available; primary was quarantined.
    CorruptNoBackup {
        corrupt_backup: Option<PathBuf>,
        reason: String,
    },
}

/// Outcome of a transactional update via [`AtomicJsonFile::update_raw`].
#[derive(Debug)]
pub struct UpdateMetadata {
    /// Set when the primary file had to be quarantined before applying the update.
    pub corrupt_backup: Option<PathBuf>,
    /// Reason the primary file was quarantined, if any.
    pub corrupt_reason: Option<String>,
    /// Whether the update restored from `.bak` before applying the mutator.
    pub recovered_from_backup: bool,
    /// Whether bytes on disk actually changed.
    pub wrote_disk: bool,
}

/// Failure modes for [`AtomicJsonFile::update_typed_and_sync_backup`].
#[derive(Debug)]
pub enum SyncedBackupUpdateError {
    /// Neither primary nor `.bak` points to the new payload: either the `.bak` write failed before
    /// replacing `.bak`, or `.bak` was cleanly rolled back (including parent directory sync) after
    /// a pre-replace failure. Callers can safely roll back staged external changes and keep using
    /// the previous state.
    RolledBack(io::Error),
    /// Either primary was already replaced on disk (only parent directory sync failed), or rolling
    /// `.bak` back to its previous state failed or could not be confirmed durable. Callers must
    /// preserve both old and new external data copies and surface a recovery error.
    PartialCommit {
        write_error: io::Error,
        rollback_error: Option<io::Error>,
    },
}

impl std::fmt::Display for SyncedBackupUpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RolledBack(err) => err.fmt(f),
            Self::PartialCommit {
                write_error,
                rollback_error: Some(rollback_error),
            } => write!(
                f,
                "config commit failed ({write_error}) and rolling back backup also failed ({rollback_error})"
            ),
            Self::PartialCommit {
                write_error,
                rollback_error: None,
            } => write!(
                f,
                "config files were replaced on disk but durability sync failed ({write_error})"
            ),
        }
    }
}

impl std::error::Error for SyncedBackupUpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RolledBack(err) => Some(err),
            Self::PartialCommit { write_error, .. } => Some(write_error),
        }
    }
}

/// Distinguishes whether an atomic file replacement failed before `rename` (target untouched) or
/// after `rename` succeeded during parent directory sync (target already holds the new bytes).
#[derive(Debug)]
enum AtomicWriteError {
    BeforeReplace(io::Error),
    AfterReplaceDirSync(io::Error),
}

impl AtomicWriteError {
    fn into_io(self) -> io::Error {
        match self {
            Self::BeforeReplace(err) | Self::AfterReplaceDirSync(err) => err,
        }
    }
}

/// Cross-process locked, crash-safe JSON persistence backed by:
/// - `<name>` (primary file, pretty-printed UTF-8 JSON with trailing newline)
/// - `<name>.bak` (last known good copy for automatic corruption recovery)
/// - `<name>.corrupt` (quarantined corrupt payload when recovery runs)
/// - `<lock_path>` (advisory OS file lock, never replaced by `rename`)
pub struct AtomicJsonFile {
    path: PathBuf,
    bak_path: PathBuf,
    lock_path: PathBuf,
    private: bool,
    in_process_lock: Mutex<()>,
}

impl AtomicJsonFile {
    /// Creates an [`AtomicJsonFile`] for `path` using `<stem>.lock` in the same directory
    /// (e.g. `config.json` -> `config.lock`, `state.json` -> `state.lock`) and `0600` permissions
    /// on Unix.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let bak_path = sibling_path(&path, ".bak");
        let lock_path = lock_path_for(&path);
        Self {
            path,
            bak_path,
            lock_path,
            private: true,
            in_process_lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn bak_path(&self) -> &Path {
        &self.bak_path
    }

    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Reads the JSON value without acquiring the write lock or modifying disk.
    ///
    /// Falls back to `.bak` if the primary file is missing or corrupt. Transient I/O errors on
    /// either file are returned as `Err(ReadError::Io(_))`.
    pub fn read_raw_readonly(&self) -> Result<Option<Value>, ReadError> {
        match read_json_file::<Value>(&self.path) {
            Ok(Some(v)) => Ok(Some(v)),
            Ok(None) => match read_json_file::<Value>(&self.bak_path) {
                Ok(v) => Ok(v),
                Err(ReadError::Io(e)) => Err(ReadError::Io(e)),
                Err(ReadError::Corrupt(_)) => Ok(None),
            },
            Err(ReadError::Io(e)) => Err(ReadError::Io(e)),
            Err(ReadError::Corrupt(primary_err)) => match read_json_file::<Value>(&self.bak_path) {
                Ok(Some(v)) => Ok(Some(v)),
                Err(ReadError::Io(e)) => Err(ReadError::Io(e)),
                Ok(None) | Err(ReadError::Corrupt(_)) => Err(ReadError::Corrupt(primary_err)),
            },
        }
    }

    /// Reads and decodes the file without acquiring write locks or modifying disk.
    ///
    /// Falls back to `.bak` whenever the primary file is missing, has corrupt JSON, or fails
    /// schema-level `decode`. Transient I/O errors are returned as `Err(_)` without masking them.
    pub fn read_typed_readonly<T, E, F>(&self, mut decode: F) -> Result<Option<T>, String>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
    {
        match read_json_file::<Value>(&self.path) {
            Ok(Some(raw)) => match decode(raw) {
                Ok(v) => Ok(Some(v)),
                Err(primary_err) => match read_json_file::<Value>(&self.bak_path) {
                    Ok(Some(bak_raw)) => match decode(bak_raw) {
                        Ok(v) => Ok(Some(v)),
                        Err(_) => Err(primary_err.to_string()),
                    },
                    Err(ReadError::Io(e)) => Err(e.to_string()),
                    Ok(None) | Err(ReadError::Corrupt(_)) => Err(primary_err.to_string()),
                },
            },
            Ok(None) => match read_json_file::<Value>(&self.bak_path) {
                Ok(Some(bak_raw)) => match decode(bak_raw) {
                    Ok(v) => Ok(Some(v)),
                    Err(_) => Ok(None),
                },
                Ok(None) | Err(ReadError::Corrupt(_)) => Ok(None),
                Err(ReadError::Io(e)) => Err(e.to_string()),
            },
            Err(ReadError::Io(e)) => Err(e.to_string()),
            Err(ReadError::Corrupt(primary_err)) => match read_json_file::<Value>(&self.bak_path) {
                Ok(Some(bak_raw)) => match decode(bak_raw) {
                    Ok(v) => Ok(Some(v)),
                    Err(_) => Err(primary_err.to_string()),
                },
                Err(ReadError::Io(e)) => Err(e.to_string()),
                Ok(None) | Err(ReadError::Corrupt(_)) => Err(primary_err.to_string()),
            },
        }
    }

    /// Loads and decodes the file while holding both in-process and cross-process locks.
    ///
    /// - Transient I/O errors on either primary or `.bak` propagate untouched (never quarantine
    ///   or overwrite).
    /// - Corrupt JSON or schema decode failures read `.bak` first, then quarantine the primary
    ///   file to `.corrupt`, restore from `.bak` if valid (rewriting primary atomically), or
    ///   report [`LoadOutcome::CorruptNoBackup`].
    pub fn load_or_recover<T, E, F>(&self, mut decode: F) -> io::Result<LoadOutcome<T>>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
    {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;

        match read_json_bytes_and_value(&self.path) {
            Ok(Some((_bytes, raw))) => match decode(raw) {
                Ok(value) => Ok(LoadOutcome::Loaded(value)),
                Err(decode_err) => {
                    let reason = decode_err.to_string();
                    self.recover_corrupt_locked(reason, decode)
                }
            },
            Ok(None) => {
                // Primary absent; check if a valid backup exists from a partial recovery.
                match self.read_backup_typed(&mut decode)? {
                    BackupLoad::Valid { bytes, value } => {
                        write_bytes_atomically(&self.path, &bytes, self.private)?;
                        Ok(LoadOutcome::RecoveredFromBackup {
                            value,
                            corrupt_backup: None,
                            reason: "primary file missing; restored from backup".into(),
                        })
                    }
                    BackupLoad::Missing | BackupLoad::Corrupt(_) => Ok(LoadOutcome::Missing),
                }
            }
            Err(ReadError::Io(e)) => Err(e),
            Err(ReadError::Corrupt(parse_err)) => {
                self.recover_corrupt_locked(parse_err.to_string(), decode)
            }
        }
    }

    /// Loads and decodes the file while holding both in-process and cross-process locks, and
    /// atomically resets the primary file to `default_value()` **under the same lock** when the
    /// primary file (or a lone `.bak` with primary absent) is corrupt and no valid backup exists.
    ///
    /// Unlike [`Self::load_or_recover`] followed by an unlocked `save_raw`, this eliminates the
    /// lock-release window between quarantining a corrupt file and writing clean defaults,
    /// propagates reset write errors instead of silently swallowing them, and distinguishes a
    /// truly absent file pair from a missing primary with a corrupt `.bak`.
    pub fn load_or_recover_or_reset<T, E, F, D, S>(
        &self,
        mut decode: F,
        default_value: D,
        encode: S,
    ) -> io::Result<LoadOrResetOutcome<T>>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        D: FnOnce() -> T,
        S: FnOnce(&T) -> io::Result<Value>,
    {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;

        match read_json_bytes_and_value(&self.path) {
            Ok(Some((_bytes, raw))) => match decode(raw) {
                Ok(value) => Ok(LoadOrResetOutcome::Loaded(value)),
                Err(decode_err) => self.recover_or_reset_corrupt_locked(
                    decode_err.to_string(),
                    decode,
                    default_value,
                    encode,
                ),
            },
            Ok(None) => match self.read_backup_typed(&mut decode)? {
                BackupLoad::Valid { bytes, value } => {
                    write_bytes_atomically(&self.path, &bytes, self.private)?;
                    Ok(LoadOrResetOutcome::RecoveredFromBackup {
                        value,
                        corrupt_backup: None,
                        reason: "primary file missing; restored from backup".into(),
                    })
                }
                BackupLoad::Missing => Ok(LoadOrResetOutcome::Missing),
                BackupLoad::Corrupt(bak_reason) => {
                    let corrupt_backup = quarantine_file(&self.bak_path)?;
                    let defaults = default_value();
                    let encoded = encode(&defaults)?;
                    let bytes = encode_pretty_json(&encoded)?;
                    write_bytes_atomically(&self.path, &bytes, self.private)?;
                    Ok(LoadOrResetOutcome::ResetToDefault {
                        value: defaults,
                        corrupt_backup,
                        reason: format!(
                            "primary file missing and backup is corrupt ({bak_reason})"
                        ),
                    })
                }
            },
            Err(ReadError::Io(e)) => Err(e),
            Err(ReadError::Corrupt(parse_err)) => self.recover_or_reset_corrupt_locked(
                parse_err.to_string(),
                decode,
                default_value,
                encode,
            ),
        }
    }

    /// Writes `value` atomically as pretty-printed JSON while holding both locks.
    ///
    /// If the primary file already exists and is valid JSON whose bytes differ from `value`, the
    /// previous valid bytes are atomically copied into `.bak` before replacing the primary file.
    pub fn save_raw(&self, value: &Value) -> io::Result<()> {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;
        let new_bytes = encode_pretty_json(value)?;
        let prev_valid = match read_json_bytes_and_value(&self.path) {
            Ok(Some((bytes, _))) => Some(bytes),
            Ok(None) | Err(ReadError::Corrupt(_)) => None,
            Err(ReadError::Io(e)) => return Err(e),
        };
        if prev_valid.as_deref() == Some(new_bytes.as_slice()) {
            return Ok(());
        }
        if let Some(prev_bytes) = prev_valid {
            write_bytes_atomically(&self.bak_path, &prev_bytes, self.private)?;
        }
        write_bytes_atomically(&self.path, &new_bytes, self.private)
    }

    /// Atomically updates both `<name>.bak` and `<name>` to the same committed payload under one
    /// lock acquisition, rolling `<name>.bak` back if committing `<name>` fails.
    ///
    /// Used for irreversible transitions (such as storage directory migration) where both old and
    /// new external data copies exist during the commit window:
    /// 1. Writes the new payload to `.bak` first so a backup I/O failure never touches primary.
    /// 2. Commits the new payload to primary.
    /// 3. If step 2 fails, restores `.bak` to the prior valid bytes (or removes `.bak` if none
    ///    existed). Returns [`SyncedBackupUpdateError::RolledBack`] only when rollback succeeds,
    ///    and [`SyncedBackupUpdateError::PartialCommit`] if rollback also fails.
    pub fn update_typed_and_sync_backup<T, R, E, D, Def, Enc, Mut>(
        &self,
        decode: D,
        default_value: Def,
        encode: Enc,
        mutator: Mut,
    ) -> Result<(R, UpdateMetadata), SyncedBackupUpdateError>
    where
        D: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        Def: FnOnce(bool) -> T,
        Enc: FnOnce(&T) -> io::Result<Value>,
        Mut: FnOnce(T) -> io::Result<(T, R)>,
    {
        self.update_typed_and_sync_backup_with(
            decode,
            default_value,
            encode,
            mutator,
            write_bytes_atomically_detailed,
        )
    }

    fn update_typed_and_sync_backup_with<T, R, E, D, Def, Enc, Mut, W>(
        &self,
        mut decode: D,
        default_value: Def,
        encode: Enc,
        mutator: Mut,
        mut write_atomically: W,
    ) -> Result<(R, UpdateMetadata), SyncedBackupUpdateError>
    where
        D: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        Def: FnOnce(bool) -> T,
        Enc: FnOnce(&T) -> io::Result<Value>,
        Mut: FnOnce(T) -> io::Result<(T, R)>,
        W: FnMut(&Path, &[u8], bool) -> Result<(), AtomicWriteError>,
    {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self
            .acquire_file_lock()
            .map_err(SyncedBackupUpdateError::RolledBack)?;

        let mut prev_valid_bytes: Option<Vec<u8>> = None;
        let mut recovered_bak_bytes: Option<Vec<u8>> = None;
        let mut corrupt_reason: Option<String> = None;
        let mut recovered_from_backup = false;

        let current = match read_json_bytes_and_value(&self.path) {
            Ok(Some((bytes, raw))) => match decode(raw) {
                Ok(decoded) => {
                    prev_valid_bytes = Some(bytes);
                    decoded
                }
                Err(err) => {
                    corrupt_reason = Some(err.to_string());
                    match self
                        .read_backup_typed(&mut decode)
                        .map_err(SyncedBackupUpdateError::RolledBack)?
                    {
                        BackupLoad::Valid { bytes, value } => {
                            recovered_from_backup = true;
                            recovered_bak_bytes = Some(bytes);
                            value
                        }
                        BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(true),
                    }
                }
            },
            Ok(None) => match self
                .read_backup_typed(&mut decode)
                .map_err(SyncedBackupUpdateError::RolledBack)?
            {
                BackupLoad::Valid { bytes, value } => {
                    recovered_from_backup = true;
                    recovered_bak_bytes = Some(bytes);
                    value
                }
                BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(false),
            },
            Err(ReadError::Io(e)) => return Err(SyncedBackupUpdateError::RolledBack(e)),
            Err(ReadError::Corrupt(err)) => {
                corrupt_reason = Some(err.to_string());
                match self
                    .read_backup_typed(&mut decode)
                    .map_err(SyncedBackupUpdateError::RolledBack)?
                {
                    BackupLoad::Valid { bytes, value } => {
                        recovered_from_backup = true;
                        recovered_bak_bytes = Some(bytes);
                        value
                    }
                    BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(true),
                }
            }
        };

        let (next_typed, result) = mutator(current).map_err(SyncedBackupUpdateError::RolledBack)?;
        let next_value = encode(&next_typed).map_err(SyncedBackupUpdateError::RolledBack)?;
        let new_bytes =
            encode_pretty_json(&next_value).map_err(SyncedBackupUpdateError::RolledBack)?;

        let rollback_bak = |write_fn: &mut W| -> Result<(), AtomicWriteError> {
            match prev_valid_bytes
                .as_deref()
                .or(recovered_bak_bytes.as_deref())
            {
                Some(restore_bytes) => write_fn(&self.bak_path, restore_bytes, self.private),
                None => {
                    match fs::remove_file(&self.bak_path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                        Err(e) => return Err(AtomicWriteError::BeforeReplace(e)),
                    }
                    let parent = self
                        .bak_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    sync_parent_dir(parent).map_err(AtomicWriteError::AfterReplaceDirSync)
                }
            }
        };

        // Write `.bak` FIRST so a pre-replace backup failure leaves primary completely untouched.
        // If `.bak` was already replaced and only parent directory sync failed, only claim
        // `RolledBack` when restoring `.bak` (including directory sync) fully succeeds.
        match write_atomically(&self.bak_path, &new_bytes, self.private) {
            Ok(()) => {}
            Err(AtomicWriteError::BeforeReplace(err)) => {
                return Err(SyncedBackupUpdateError::RolledBack(err));
            }
            Err(AtomicWriteError::AfterReplaceDirSync(write_error)) => {
                return match rollback_bak(&mut write_atomically) {
                    Ok(()) => Err(SyncedBackupUpdateError::RolledBack(write_error)),
                    Err(rollback_err) => Err(SyncedBackupUpdateError::PartialCommit {
                        write_error,
                        rollback_error: Some(rollback_err.into_io()),
                    }),
                };
            }
        }

        // If primary already matches `new_bytes` and wasn't corrupt/missing, `.bak` is now synced
        // and we are done without rewriting primary.
        if corrupt_reason.is_none()
            && !recovered_from_backup
            && prev_valid_bytes.as_deref() == Some(new_bytes.as_slice())
        {
            return Ok((
                result,
                UpdateMetadata {
                    corrupt_backup: None,
                    corrupt_reason: None,
                    recovered_from_backup: false,
                    wrote_disk: false,
                },
            ));
        }

        let corrupt_backup = if corrupt_reason.is_some() {
            match quarantine_file(&self.path) {
                Ok(backup) => backup,
                Err(write_error) => {
                    return match rollback_bak(&mut write_atomically) {
                        Ok(()) => Err(SyncedBackupUpdateError::RolledBack(write_error)),
                        Err(rollback_err) => Err(SyncedBackupUpdateError::PartialCommit {
                            write_error,
                            rollback_error: Some(rollback_err.into_io()),
                        }),
                    };
                }
            }
        } else {
            None
        };

        match write_atomically(&self.path, &new_bytes, self.private) {
            Ok(()) => Ok((
                result,
                UpdateMetadata {
                    corrupt_backup,
                    corrupt_reason,
                    recovered_from_backup,
                    wrote_disk: true,
                },
            )),
            Err(AtomicWriteError::BeforeReplace(write_error)) => {
                // Primary was never replaced; roll `.bak` back to the pre-update valid state so
                // recovery cannot point to the uncommitted payload.
                match rollback_bak(&mut write_atomically) {
                    Ok(()) => Err(SyncedBackupUpdateError::RolledBack(write_error)),
                    Err(rollback_err) => Err(SyncedBackupUpdateError::PartialCommit {
                        write_error,
                        rollback_error: Some(rollback_err.into_io()),
                    }),
                }
            }
            Err(AtomicWriteError::AfterReplaceDirSync(write_error)) => {
                // Primary AND `.bak` have already been replaced with `new_bytes` on disk; do not
                // roll `.bak` back out of sync with primary, and never claim `RolledBack` so the
                // caller preserves both origin and target data copies.
                Err(SyncedBackupUpdateError::PartialCommit {
                    write_error,
                    rollback_error: None,
                })
            }
        }
    }

    /// Executes a typed atomic read-modify-write transaction under in-process + cross-process
    /// locks, handling both JSON syntax corruption and schema-level decode corruption uniformly:
    ///
    /// - If the existing primary file decodes cleanly via `decode`, `mutator` runs against it;
    ///   any error returned by `mutator` aborts the transaction without touching disk.
    /// - If the primary file has corrupt JSON or fails `decode`, recovery tries `.bak` (via
    ///   `decode`) before falling back to `default_value()`, runs `mutator`, and only quarantines
    ///   the corrupt primary to `.corrupt` once `mutator` succeeds.
    /// - Transient I/O errors on either primary or `.bak` propagate immediately without
    ///   quarantining or modifying disk.
    pub fn update_typed<T, R, E, D, Def, Enc, Mut>(
        &self,
        decode: D,
        default_value: Def,
        encode: Enc,
        mutator: Mut,
    ) -> io::Result<(R, UpdateMetadata)>
    where
        D: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        Def: FnOnce() -> T,
        Enc: FnOnce(&T) -> io::Result<Value>,
        Mut: FnOnce(T) -> io::Result<(T, R)>,
    {
        self.update_typed_conditional(
            decode,
            |_is_corrupt| default_value(),
            encode,
            |current| {
                let (next, result) = mutator(current)?;
                Ok((Some(next), result))
            },
        )
    }

    /// Conditional variant of [`Self::update_typed`]: `mutator` runs against the locked, freshly
    /// decoded on-disk value and returns `Ok((None, result))` to skip writing or quarantining disk
    /// when a precondition no longer holds.
    ///
    /// Calls `default_value(false)` when neither primary nor `.bak` exists on disk, and
    /// `default_value(true)` when primary is corrupt and no valid `.bak` is available.
    pub fn update_typed_conditional<T, R, E, D, Def, Enc, Mut>(
        &self,
        mut decode: D,
        default_value: Def,
        encode: Enc,
        mutator: Mut,
    ) -> io::Result<(R, UpdateMetadata)>
    where
        D: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        Def: FnOnce(bool) -> T,
        Enc: FnOnce(&T) -> io::Result<Value>,
        Mut: FnOnce(T) -> io::Result<(Option<T>, R)>,
    {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;

        let mut prev_valid_bytes: Option<Vec<u8>> = None;
        let mut corrupt_reason: Option<String> = None;
        let mut recovered_from_backup = false;

        let current = match read_json_bytes_and_value(&self.path) {
            Ok(Some((bytes, raw))) => match decode(raw) {
                Ok(decoded) => {
                    prev_valid_bytes = Some(bytes);
                    decoded
                }
                Err(err) => {
                    corrupt_reason = Some(err.to_string());
                    match self.read_backup_typed(&mut decode)? {
                        BackupLoad::Valid { value, .. } => {
                            recovered_from_backup = true;
                            value
                        }
                        BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(true),
                    }
                }
            },
            Ok(None) => match self.read_backup_typed(&mut decode)? {
                BackupLoad::Valid { value, .. } => {
                    recovered_from_backup = true;
                    value
                }
                BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(false),
            },
            Err(ReadError::Io(e)) => return Err(e),
            Err(ReadError::Corrupt(err)) => {
                corrupt_reason = Some(err.to_string());
                match self.read_backup_typed(&mut decode)? {
                    BackupLoad::Valid { value, .. } => {
                        recovered_from_backup = true;
                        value
                    }
                    BackupLoad::Missing | BackupLoad::Corrupt(_) => default_value(true),
                }
            }
        };

        let (maybe_next, result) = mutator(current)?;
        let Some(next_typed) = maybe_next else {
            return Ok((
                result,
                UpdateMetadata {
                    corrupt_backup: None,
                    corrupt_reason: None,
                    recovered_from_backup: false,
                    wrote_disk: false,
                },
            ));
        };
        let next_value = encode(&next_typed)?;
        let new_bytes = encode_pretty_json(&next_value)?;

        let corrupt_backup = if corrupt_reason.is_some() {
            quarantine_file(&self.path)?
        } else {
            None
        };

        if corrupt_backup.is_none()
            && !recovered_from_backup
            && prev_valid_bytes.as_deref() == Some(new_bytes.as_slice())
        {
            return Ok((
                result,
                UpdateMetadata {
                    corrupt_backup: None,
                    corrupt_reason: None,
                    recovered_from_backup: false,
                    wrote_disk: false,
                },
            ));
        }

        if let Some(prev_bytes) = prev_valid_bytes {
            write_bytes_atomically(&self.bak_path, &prev_bytes, self.private)?;
        }
        write_bytes_atomically(&self.path, &new_bytes, self.private)?;

        Ok((
            result,
            UpdateMetadata {
                corrupt_backup,
                corrupt_reason,
                recovered_from_backup,
                wrote_disk: true,
            },
        ))
    }

    /// Executes an atomic read-modify-write transaction under in-process + cross-process locks.
    ///
    /// `mutator` receives the latest decoded disk JSON (`None` if absent or unrecoverably corrupt)
    /// and returns `(next_json_value, caller_result)`. Returning `Err` aborts the transaction
    /// without touching disk.
    pub fn update_raw<R, F>(&self, mutator: F) -> io::Result<(R, UpdateMetadata)>
    where
        F: FnOnce(Option<Value>) -> io::Result<(Value, R)>,
    {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;

        let mut prev_valid_bytes: Option<Vec<u8>> = None;
        let mut corrupt_reason: Option<String> = None;
        let mut recovered_from_backup = false;

        let initial_value = match read_json_bytes_and_value(&self.path) {
            Ok(Some((bytes, value))) => {
                prev_valid_bytes = Some(bytes);
                Some(value)
            }
            Ok(None) => match read_json_bytes_and_value(&self.bak_path) {
                Ok(Some((_bak_bytes, bak_value))) => {
                    recovered_from_backup = true;
                    Some(bak_value)
                }
                Ok(None) | Err(ReadError::Corrupt(_)) => None,
                Err(ReadError::Io(e)) => return Err(e),
            },
            Err(ReadError::Io(e)) => return Err(e),
            Err(ReadError::Corrupt(e)) => {
                corrupt_reason = Some(e.to_string());
                match read_json_bytes_and_value(&self.bak_path) {
                    Ok(Some((_bak_bytes, bak_value))) => {
                        recovered_from_backup = true;
                        Some(bak_value)
                    }
                    Ok(None) | Err(ReadError::Corrupt(_)) => None,
                    Err(ReadError::Io(e)) => return Err(e),
                }
            }
        };

        let (next_value, result) = mutator(initial_value)?;
        let new_bytes = encode_pretty_json(&next_value)?;

        // Quarantine only once the mutator succeeded so a rejected update never disturbs disk.
        let corrupt_backup = if corrupt_reason.is_some() {
            quarantine_file(&self.path)?
        } else {
            None
        };

        if corrupt_backup.is_none()
            && !recovered_from_backup
            && prev_valid_bytes.as_deref() == Some(new_bytes.as_slice())
        {
            return Ok((
                result,
                UpdateMetadata {
                    corrupt_backup: None,
                    corrupt_reason: None,
                    recovered_from_backup: false,
                    wrote_disk: false,
                },
            ));
        }

        if let Some(prev_bytes) = prev_valid_bytes {
            write_bytes_atomically(&self.bak_path, &prev_bytes, self.private)?;
        }
        write_bytes_atomically(&self.path, &new_bytes, self.private)?;

        Ok((
            result,
            UpdateMetadata {
                corrupt_backup,
                corrupt_reason,
                recovered_from_backup,
                wrote_disk: true,
            },
        ))
    }

    /// Quarantines the current primary file to `.corrupt` while holding locks.
    pub fn quarantine(&self) -> io::Result<Option<PathBuf>> {
        let _mem_guard = self
            .in_process_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_guard = self.acquire_file_lock()?;
        quarantine_file(&self.path)
    }

    fn read_backup_typed<T, E, F>(&self, decode: &mut F) -> io::Result<BackupLoad<T>>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
    {
        match read_json_bytes_and_value(&self.bak_path) {
            Ok(Some((bytes, bak_raw))) => match decode(bak_raw) {
                Ok(value) => Ok(BackupLoad::Valid { bytes, value }),
                Err(err) => Ok(BackupLoad::Corrupt(err.to_string())),
            },
            Ok(None) => Ok(BackupLoad::Missing),
            Err(ReadError::Corrupt(err)) => Ok(BackupLoad::Corrupt(err.to_string())),
            Err(ReadError::Io(e)) => Err(e),
        }
    }

    fn recover_corrupt_locked<T, E, F>(
        &self,
        reason: String,
        mut decode: F,
    ) -> io::Result<LoadOutcome<T>>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
    {
        // Read `.bak` BEFORE quarantining primary so a transient I/O error on `.bak` aborts
        // cleanly without disturbing the primary file.
        let backup = self.read_backup_typed(&mut decode)?;
        let corrupt_backup = quarantine_file(&self.path)?;
        match backup {
            BackupLoad::Valid { bytes, value } => {
                write_bytes_atomically(&self.path, &bytes, self.private)?;
                Ok(LoadOutcome::RecoveredFromBackup {
                    value,
                    corrupt_backup,
                    reason,
                })
            }
            BackupLoad::Missing | BackupLoad::Corrupt(_) => Ok(LoadOutcome::CorruptNoBackup {
                corrupt_backup,
                reason,
            }),
        }
    }

    fn recover_or_reset_corrupt_locked<T, E, F, D, S>(
        &self,
        reason: String,
        mut decode: F,
        default_value: D,
        encode: S,
    ) -> io::Result<LoadOrResetOutcome<T>>
    where
        F: FnMut(Value) -> Result<T, E>,
        E: std::fmt::Display,
        D: FnOnce() -> T,
        S: FnOnce(&T) -> io::Result<Value>,
    {
        // Read `.bak` BEFORE quarantining primary so a transient I/O error on `.bak` aborts
        // cleanly without disturbing the primary file.
        let backup = self.read_backup_typed(&mut decode)?;
        let corrupt_backup = quarantine_file(&self.path)?;
        match backup {
            BackupLoad::Valid { bytes, value } => {
                write_bytes_atomically(&self.path, &bytes, self.private)?;
                Ok(LoadOrResetOutcome::RecoveredFromBackup {
                    value,
                    corrupt_backup,
                    reason,
                })
            }
            BackupLoad::Missing => {
                let defaults = default_value();
                let encoded = encode(&defaults)?;
                let bytes = encode_pretty_json(&encoded)?;
                write_bytes_atomically(&self.path, &bytes, self.private)?;
                Ok(LoadOrResetOutcome::ResetToDefault {
                    value: defaults,
                    corrupt_backup,
                    reason,
                })
            }
            BackupLoad::Corrupt(_) => {
                let _ = quarantine_file(&self.bak_path);
                let defaults = default_value();
                let encoded = encode(&defaults)?;
                let bytes = encode_pretty_json(&encoded)?;
                write_bytes_atomically(&self.path, &bytes, self.private)?;
                Ok(LoadOrResetOutcome::ResetToDefault {
                    value: defaults,
                    corrupt_backup,
                    reason,
                })
            }
        }
    }

    fn acquire_file_lock(&self) -> io::Result<FileLockGuard> {
        if let Some(parent) = self
            .lock_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)
                .map_err(|e| path_context(&self.lock_path, e, "create the parent of"))?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        if self.private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&self.lock_path)
            .map_err(|e| path_context(&self.lock_path, e, "open lock"))?;
        file.lock()
            .map_err(|e| path_context(&self.lock_path, e, "lock"))?;
        Ok(FileLockGuard { file })
    }
}

enum BackupLoad<T> {
    Valid { bytes: Vec<u8>, value: T },
    Missing,
    Corrupt(String),
}

struct FileLockGuard {
    file: File,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn encode_pretty_json(value: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn read_json_file<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, ReadError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ReadError::Io(path_context(path, e, "read"))),
    };
    // okio `readUtf8` replaces malformed bytes instead of failing.
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(&text)
        .map(Some)
        .map_err(ReadError::Corrupt)
}

fn read_json_bytes_and_value(path: &Path) -> Result<Option<(Vec<u8>, Value)>, ReadError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ReadError::Io(path_context(path, e, "read"))),
    };
    let text = String::from_utf8_lossy(&bytes);
    let value = serde_json::from_str::<Value>(&text).map_err(ReadError::Corrupt)?;
    Ok(Some((bytes, value)))
}

fn write_bytes_atomically(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    write_bytes_atomically_detailed(path, bytes, private).map_err(AtomicWriteError::into_io)
}

fn write_bytes_atomically_detailed(
    path: &Path,
    bytes: &[u8],
    private: bool,
) -> Result<(), AtomicWriteError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            AtomicWriteError::BeforeReplace(path_context(path, e, "create the parent of"))
        })?;
    }
    let temp = sibling_path(path, &format!(".{:x}.tmp", temp_suffix()));
    if let Err(e) =
        write_and_sync_new(&temp, bytes, private).and_then(|()| rename_with_retry(&temp, path))
    {
        let _ = fs::remove_file(&temp);
        return Err(AtomicWriteError::BeforeReplace(path_context(
            path, e, "write",
        )));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_parent_dir(parent).map_err(|e| {
        AtomicWriteError::AfterReplaceDirSync(path_context(path, e, "sync parent directory of"))
    })
}

fn quarantine_file(path: &Path) -> io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let target = sibling_path(path, ".corrupt");
    atomic_rename(path, &target).map_err(|e| path_context(path, e, "quarantine"))?;
    Ok(Some(target))
}

fn write_and_sync_new(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    // On macOS Rust's `sync_all` uses `F_FULLFSYNC` (with fsync fallback); on Linux `fsync`;
    // on Windows `FlushFileBuffers`.
    file.sync_all()?;
    Ok(())
}

fn atomic_rename(src: &Path, dst: &Path) -> io::Result<()> {
    rename_with_retry(src, dst)?;
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_parent_dir(parent)?;
    Ok(())
}

#[cfg(windows)]
fn rename_with_retry(src: &Path, dst: &Path) -> io::Result<()> {
    let mut last_err = None;
    for (attempt, delay_ms) in std::iter::once(0u64)
        .chain(RENAME_RETRY_BACKOFF_MS.iter().copied())
        .enumerate()
    {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if is_retryable_windows_rename_error(&err) => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.expect("retry loop executed at least once"))
}

#[cfg(not(windows))]
fn rename_with_retry(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(any(windows, test))]
fn is_retryable_windows_rename_error(err: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    err.kind() == io::ErrorKind::PermissionDenied
        || matches!(
            err.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        )
}

#[cfg(unix)]
fn sync_parent_dir(dir: &Path) -> io::Result<()> {
    let dir_file = match File::open(dir) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(e) => return Err(e),
    };
    match dir_file.sync_all() {
        Ok(()) => Ok(()),
        // Virtual/network filesystems (FUSE, NFS, read-only bind mounts) may reject directory fsync.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(e) => {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if matches!(e.raw_os_error(), Some(libc_einval_or_ebadf) if is_ignorable_dir_sync_errno(libc_einval_or_ebadf))
            {
                return Ok(());
            }
            Err(e)
        }
    }
}

#[cfg(target_os = "macos")]
fn is_ignorable_dir_sync_errno(errno: i32) -> bool {
    // EBADF (9), EINVAL (22), ENOTSUP (45), EROFS (30)
    matches!(errno, 9 | 22 | 30 | 45)
}

#[cfg(target_os = "linux")]
fn is_ignorable_dir_sync_errno(errno: i32) -> bool {
    // EBADF (9), EINVAL (22), EROFS (30), EOPNOTSUPP (95)
    matches!(errno, 9 | 22 | 30 | 95)
}

#[cfg(not(unix))]
fn sync_parent_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

fn path_context(path: &Path, e: io::Error, action: &str) -> io::Error {
    io::Error::new(
        e.kind(),
        format!("failed to {action} {}: {e}", path.display()),
    )
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn lock_path_for(path: &Path) -> PathBuf {
    match path.file_stem() {
        Some(stem) => {
            let mut lock_name = stem.to_os_string();
            lock_name.push(".lock");
            match path.parent() {
                Some(parent) => parent.join(lock_name),
                None => PathBuf::from(lock_name),
            }
        }
        None => sibling_path(path, ".lock"),
    }
}

/// Unique enough to keep concurrent writers of the same path off each other's temp file.
fn temp_suffix() -> u128 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let seq = u128::from(TEMP_COUNTER.fetch_add(1, Ordering::Relaxed));
    nanos ^ (u128::from(std::process::id()) << 96) ^ (seq << 64)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Payload {
        value: String,
    }

    fn payload(value: &str) -> Payload {
        Payload {
            value: value.to_string(),
        }
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn save_writes_content_readable_by_read() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save(&payload("hello")).unwrap();
        assert_eq!(persist.read::<Payload>().unwrap(), Some(payload("hello")));
        assert_eq!(
            fs::read_to_string(persist.path()).unwrap(),
            r#"{"value":"hello"}"#
        );
    }

    #[test]
    fn save_leaves_no_temp_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save(&payload("a")).unwrap();
        persist.save(&payload("b")).unwrap();
        assert_eq!(entries(dir.path()), ["payload.json"]);
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("a/b/payload.json"));
        persist.save(&payload("x")).unwrap();
        assert_eq!(persist.read::<Payload>().unwrap(), Some(payload("x")));
    }

    #[test]
    fn exists_reflects_file_presence() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert!(!persist.exists());
        persist.save(&payload("x")).unwrap();
        assert!(persist.exists());
    }

    #[test]
    fn read_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert!(matches!(persist.read::<Payload>(), Ok(None)));
    }

    #[test]
    fn read_invalid_json_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save_bytes(b"{ not valid json").unwrap();
        assert!(matches!(
            persist.read::<Payload>(),
            Err(ReadError::Corrupt(_))
        ));
    }

    #[test]
    fn read_directory_is_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.json");
        fs::create_dir(&path).unwrap();
        let persist = OneFilePersist::new(path);
        assert!(matches!(persist.read::<Payload>(), Err(ReadError::Io(_))));
    }

    #[test]
    fn quarantine_moves_the_file_aside_preserving_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save_bytes(b"{ broken").unwrap();
        let backup = persist.quarantine().unwrap().unwrap();
        assert_eq!(backup, dir.path().join("payload.json.corrupt"));
        assert!(!persist.exists());
        assert_eq!(fs::read(&backup).unwrap(), b"{ broken");
    }

    #[test]
    fn quarantine_returns_none_when_there_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert_eq!(persist.quarantine().unwrap(), None);
    }

    #[test]
    fn quarantine_replaces_an_existing_corrupt_backup() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        fs::write(dir.path().join("payload.json.corrupt"), "old").unwrap();
        persist.save_bytes(b"new").unwrap();
        let backup = persist.quarantine().unwrap().unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), "new");
    }

    #[test]
    fn failed_write_cleans_up_its_temp_file_and_propagates_the_error() {
        let dir = tempfile::tempdir().unwrap();
        // A non-empty directory at the target: the temp write succeeds, the rename fails.
        let target = dir.path().join("payload.json");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("occupant"), "keep").unwrap();
        let persist = OneFilePersist::new(&target);

        assert!(persist.save(&payload("hello")).is_err());
        assert_eq!(entries(dir.path()), ["payload.json"]);
        assert_eq!(fs::read_to_string(target.join("occupant")).unwrap(), "keep");
    }

    #[test]
    fn atomic_json_file_updates_bak_and_recovers_from_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        assert_eq!(store.lock_path(), dir.path().join("config.lock"));
        assert_eq!(store.bak_path(), dir.path().join("config.json.bak"));

        store.save_raw(&json!({"v": 1})).unwrap();
        assert!(!store.bak_path().exists());

        store.save_raw(&json!({"v": 2})).unwrap();
        assert!(store.bak_path().exists());
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(store.bak_path()).unwrap()).unwrap(),
            json!({"v": 1})
        );

        // Corrupt the primary file; load_or_recover must quarantine it and restore v1 from .bak.
        fs::write(store.path(), "{ truncated").unwrap();
        let outcome = store
            .load_or_recover(|val| -> Result<i64, &'static str> {
                val.get("v").and_then(Value::as_i64).ok_or("missing v")
            })
            .unwrap();
        match outcome {
            LoadOutcome::RecoveredFromBackup {
                value,
                corrupt_backup,
                ..
            } => {
                assert_eq!(value, 1);
                assert_eq!(corrupt_backup, Some(dir.path().join("config.json.corrupt")));
            }
            other => panic!("expected recovery from backup, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("config.json.corrupt")).unwrap(),
            "{ truncated"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(store.path()).unwrap()).unwrap(),
            json!({"v": 1})
        );
    }

    #[test]
    fn atomic_json_file_readonly_falls_back_to_bak_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        store.save_raw(&json!({"v": 1})).unwrap();
        store.save_raw(&json!({"v": 2})).unwrap();
        fs::write(store.path(), "{ corrupt").unwrap();

        let val = store.read_raw_readonly().unwrap().unwrap();
        assert_eq!(val, json!({"v": 1}));
        assert!(!dir.path().join("config.json.corrupt").exists());
        assert_eq!(fs::read_to_string(store.path()).unwrap(), "{ corrupt");
    }

    #[test]
    fn atomic_json_file_io_error_never_quarantines_or_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::create_dir(&path).unwrap();
        let store = AtomicJsonFile::new(&path);

        let err = store.load_or_recover(Ok::<_, io::Error>);
        assert!(err.is_err());
        assert!(!dir.path().join("config.json.corrupt").exists());
        assert!(path.is_dir());
    }

    #[test]
    fn atomic_json_file_rejected_mutator_does_not_touch_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        store.save_raw(&json!({"port": 13129})).unwrap();

        let err = store.update_raw(|_| {
            Err::<(Value, ()), _>(io::Error::new(io::ErrorKind::InvalidInput, "bad port"))
        });
        assert!(err.is_err());
        assert_eq!(
            store.read_raw_readonly().unwrap().unwrap(),
            json!({"port": 13129})
        );
        assert!(!store.bak_path().exists());
    }

    #[test]
    fn atomic_json_file_serializes_concurrent_updates_across_handles() {
        let dir = tempfile::tempdir().unwrap();
        let path = Arc::new(dir.path().join("config.json"));
        AtomicJsonFile::new(&*path)
            .save_raw(&json!({"count": 0}))
            .unwrap();

        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    // Distinct AtomicJsonFile instances test the OS file lock, not just the
                    // in-process Mutex.
                    let handle = AtomicJsonFile::new(&*path);
                    for _ in 0..10 {
                        handle
                            .update_raw(|cur| {
                                let mut obj = cur.unwrap_or_else(|| json!({"count": 0}));
                                let next = obj["count"].as_i64().unwrap_or(0) + 1;
                                obj["count"] = json!(next);
                                Ok((obj, next))
                            })
                            .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let final_val = AtomicJsonFile::new(&*path)
            .read_raw_readonly()
            .unwrap()
            .unwrap();
        assert_eq!(final_val["count"], json!(80));
    }

    #[cfg(unix)]
    #[test]
    fn atomic_json_file_writes_with_0600_permissions_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        store.save_raw(&json!({"secret": "token"})).unwrap();
        store.save_raw(&json!({"secret": "token2"})).unwrap();

        let primary_mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
        let bak_mode = fs::metadata(store.bak_path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(primary_mode, 0o600);
        assert_eq!(bak_mode, 0o600);
    }

    #[test]
    fn windows_retryable_error_classifier_matches_transient_conflicts() {
        assert!(is_retryable_windows_rename_error(&io::Error::new(
            io::ErrorKind::PermissionDenied,
            "access denied"
        )));
        assert!(is_retryable_windows_rename_error(
            &io::Error::from_raw_os_error(32)
        ));
        assert!(is_retryable_windows_rename_error(
            &io::Error::from_raw_os_error(33)
        ));
        assert!(!is_retryable_windows_rename_error(&io::Error::new(
            io::ErrorKind::NotFound,
            "missing"
        )));
        assert_eq!(RENAME_RETRY_BACKOFF_MS.len(), 6);
    }

    #[test]
    fn backup_io_error_propagates_without_quarantining_primary_or_writing_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        fs::write(store.path(), b"{ broken primary").unwrap();
        // Make `.bak` a directory so reading it produces an I/O error portably on all OSes.
        fs::create_dir(store.bak_path()).unwrap();

        assert!(store.load_or_recover::<Value, String, _>(Ok).is_err());
        assert!(
            store
                .update_typed::<Value, (), String, _, _, _, _>(
                    Ok,
                    || json!({"default": true}),
                    |v| Ok(v.clone()),
                    |v| Ok((v, ())),
                )
                .is_err()
        );
        assert!(
            store
                .update_raw(|cur| Ok((cur.unwrap_or_else(|| json!({"default": true})), ())))
                .is_err()
        );
        // Primary file was never quarantined or overwritten with defaults.
        assert_eq!(fs::read(store.path()).unwrap(), b"{ broken primary");
        assert!(!dir.path().join("config.json.corrupt").exists());
    }

    #[test]
    fn update_typed_and_sync_backup_rolls_back_bak_on_primary_failure_and_reports_partial_commit() {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));
        store.save_raw(&json!({"v": "origin"})).unwrap();
        store.save_raw(&json!({"v": "origin-2"})).unwrap();

        // 1. Pre-replace failure on primary (2nd write) -> rolls `.bak` back cleanly (`RolledBack`).
        let mut calls = 0usize;
        let err = store
            .update_typed_and_sync_backup_with(
                Ok::<Value, String>,
                |_| json!({}),
                |v| Ok(v.clone()),
                |_| Ok((json!({"v": "target"}), ())),
                |path, bytes, private| {
                    calls += 1;
                    if calls == 2 {
                        return Err(AtomicWriteError::BeforeReplace(io::Error::other(
                            "simulated pre-replace primary write failure",
                        )));
                    }
                    write_bytes_atomically_detailed(path, bytes, private)
                },
            )
            .unwrap_err();
        assert!(matches!(err, SyncedBackupUpdateError::RolledBack(_)));
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.path()).unwrap()).unwrap(),
            json!({"v": "origin-2"})
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.bak_path()).unwrap()).unwrap(),
            json!({"v": "origin-2"})
        );

        // 2. Post-replace dir-sync failure on primary (2nd write) -> primary & `.bak` ALREADY hold
        //    `target`; must return `PartialCommit { rollback_error: None }` (never `RolledBack`)
        //    and keep primary & `.bak` mutually consistent on `target`.
        let mut calls_post_primary = 0usize;
        let err_post_primary = store
            .update_typed_and_sync_backup_with(
                Ok::<Value, String>,
                |_| json!({}),
                |v| Ok(v.clone()),
                |_| Ok((json!({"v": "target-post-primary"}), ())),
                |path, bytes, private| {
                    calls_post_primary += 1;
                    write_bytes_atomically_detailed(path, bytes, private)?;
                    if calls_post_primary == 2 {
                        return Err(AtomicWriteError::AfterReplaceDirSync(io::Error::other(
                            "simulated primary post-rename dir sync failure",
                        )));
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(matches!(
            err_post_primary,
            SyncedBackupUpdateError::PartialCommit {
                rollback_error: None,
                ..
            }
        ));
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.path()).unwrap()).unwrap(),
            json!({"v": "target-post-primary"})
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.bak_path()).unwrap()).unwrap(),
            json!({"v": "target-post-primary"})
        );

        // 3. Post-replace dir-sync failure on `.bak` (1st write) where rollback ALSO fails
        //    dir-sync -> must return `PartialCommit { rollback_error: Some(_) }` (never
        //    `RolledBack`), while a clean rollback returns `RolledBack` with `.bak` restored.
        store.save_raw(&json!({"v": "origin-3"})).unwrap();
        let mut calls_post_bak_fail = 0usize;
        let err_post_bak_fail = store
            .update_typed_and_sync_backup_with(
                Ok::<Value, String>,
                |_| json!({}),
                |v| Ok(v.clone()),
                |_| Ok((json!({"v": "target-post-bak-fail"}), ())),
                |path, bytes, private| {
                    calls_post_bak_fail += 1;
                    write_bytes_atomically_detailed(path, bytes, private)?;
                    if calls_post_bak_fail <= 2 {
                        return Err(AtomicWriteError::AfterReplaceDirSync(io::Error::other(
                            "simulated persistent dir sync failure",
                        )));
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(matches!(
            err_post_bak_fail,
            SyncedBackupUpdateError::PartialCommit {
                rollback_error: Some(_),
                ..
            }
        ));

        // 4. Post-replace dir-sync failure on `.bak` (1st write) followed by a clean rollback
        //    (2nd write succeeds with dir-sync) -> returns `RolledBack` with BOTH files on origin.
        store.save_raw(&json!({"v": "origin-4"})).unwrap();
        let mut calls_post_bak_ok = 0usize;
        let err_post_bak_ok = store
            .update_typed_and_sync_backup_with(
                Ok::<Value, String>,
                |_| json!({}),
                |v| Ok(v.clone()),
                |_| Ok((json!({"v": "target-post-bak-ok"}), ())),
                |path, bytes, private| {
                    calls_post_bak_ok += 1;
                    write_bytes_atomically_detailed(path, bytes, private)?;
                    if calls_post_bak_ok == 1 {
                        return Err(AtomicWriteError::AfterReplaceDirSync(io::Error::other(
                            "simulated transient bak dir sync failure",
                        )));
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(matches!(
            err_post_bak_ok,
            SyncedBackupUpdateError::RolledBack(_)
        ));
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.path()).unwrap()).unwrap(),
            json!({"v": "origin-4"})
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(store.bak_path()).unwrap()).unwrap(),
            json!({"v": "origin-4"})
        );

        // 5. Pre-replace primary failure + failed `.bak` rollback -> reports PartialCommit.
        let mut calls_double = 0usize;
        let err_double = store
            .update_typed_and_sync_backup_with(
                Ok::<Value, String>,
                |_| json!({}),
                |v| Ok(v.clone()),
                |_| Ok((json!({"v": "target-double"}), ())),
                |path, bytes, private| {
                    calls_double += 1;
                    if calls_double >= 2 {
                        return Err(AtomicWriteError::BeforeReplace(io::Error::other(
                            "simulated double failure",
                        )));
                    }
                    write_bytes_atomically_detailed(path, bytes, private)
                },
            )
            .unwrap_err();
        assert!(matches!(
            err_double,
            SyncedBackupUpdateError::PartialCommit {
                rollback_error: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn load_or_recover_or_reset_writes_defaults_under_lock_and_handles_missing_primary_with_corrupt_backup()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = AtomicJsonFile::new(dir.path().join("config.json"));

        // 1. Corrupt primary with no backup: quarantines primary and atomically writes clean
        // defaults under the same lock.
        fs::write(store.path(), b"{broken").unwrap();
        let outcome = store
            .load_or_recover_or_reset(
                serde_json::from_value::<Payload>,
                || payload("clean-default"),
                |p| serde_json::to_value(p).map_err(io::Error::other),
            )
            .unwrap();
        match outcome {
            LoadOrResetOutcome::ResetToDefault {
                value,
                corrupt_backup,
                ..
            } => {
                assert_eq!(value, payload("clean-default"));
                assert!(corrupt_backup.unwrap().exists());
            }
            other => panic!("expected ResetToDefault, got {other:?}"),
        }
        assert_eq!(
            serde_json::from_slice::<Payload>(&fs::read(store.path()).unwrap()).unwrap(),
            payload("clean-default")
        );

        // 2. Missing primary with a corrupt `.bak`: must NOT return `Missing`; must quarantine
        // the corrupt `.bak` and write clean defaults atomically.
        fs::remove_file(store.path()).unwrap();
        fs::write(store.bak_path(), b"{corrupt-bak").unwrap();
        let outcome = store
            .load_or_recover_or_reset(
                serde_json::from_value::<Payload>,
                || payload("reset-from-corrupt-bak"),
                |p| serde_json::to_value(p).map_err(io::Error::other),
            )
            .unwrap();
        match outcome {
            LoadOrResetOutcome::ResetToDefault {
                value,
                corrupt_backup,
                ..
            } => {
                assert_eq!(value, payload("reset-from-corrupt-bak"));
                assert!(corrupt_backup.unwrap().exists());
            }
            other => {
                panic!("expected ResetToDefault for missing primary + corrupt bak, got {other:?}")
            }
        }
        assert!(!store.bak_path().exists());
        assert_eq!(
            serde_json::from_slice::<Payload>(&fs::read(store.path()).unwrap()).unwrap(),
            payload("reset-from-corrupt-bak")
        );
    }
}
