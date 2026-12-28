//! Isolated persistent storage for explicit user-delete UUIDs recorded during cold start
//! before [`super::session::CloudSession`] has resolved server entitlement
//! (`!entitlement_resolved`).
//!
//! Keeping these entries strictly separate from `CloudTombstoneEntity` and `CloudOutboxEntity`
//! guarantees:
//! - Cold-start offline deletes by active or newly subscribed Cloud users survive restarts and
//!   promote atomically to formal tombstones + `DELETE` outbox rows once entitlement confirms.
//! - Deletes performed during an unentitled period (`CloudPlan::None`) discard cleanly without
//!   leaving stray tombstones or wiping pre-existing `CloudOutboxEntity` rows.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use tracing::error;

use crate::concurrency::lock;
use crate::persist::OneFilePersist;

const PROVISIONAL_DELETE_FILE_NAME: &str = "cloud_provisional_deletes.json";

/// Seam for storing provisional cold-start explicit user deletes before entitlement resolution.
pub trait ProvisionalCloudDeleteStore: Send + Sync {
    fn add(&self, account_id: &str, paste_uuid: &str);
    fn list(&self, account_id: &str) -> Vec<String>;
    fn contains(&self, account_id: &str, paste_uuid: &str) -> bool;
    fn remove(&self, account_id: &str, paste_uuid: &str);
    fn clear_account(&self, account_id: &str);
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProvisionalCloudDeleteSnapshot {
    #[serde(default)]
    by_account: IndexMap<String, Vec<String>>,
}

/// In-memory implementation for deterministic unit tests and ephemeral contexts.
#[derive(Default)]
pub struct InMemoryProvisionalCloudDeleteStore {
    entries: Mutex<IndexMap<String, IndexSet<String>>>,
}

impl ProvisionalCloudDeleteStore for InMemoryProvisionalCloudDeleteStore {
    fn add(&self, account_id: &str, paste_uuid: &str) {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return;
        }
        lock(&self.entries)
            .entry(acc.to_owned())
            .or_default()
            .insert(uuid.to_owned());
    }

    fn list(&self, account_id: &str) -> Vec<String> {
        let acc = account_id.trim();
        if acc.is_empty() {
            return Vec::new();
        }
        lock(&self.entries)
            .get(acc)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn contains(&self, account_id: &str, paste_uuid: &str) -> bool {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return false;
        }
        lock(&self.entries)
            .get(acc)
            .is_some_and(|set| set.contains(uuid))
    }

    fn remove(&self, account_id: &str, paste_uuid: &str) {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return;
        }
        let mut entries = lock(&self.entries);
        if let Some(set) = entries.get_mut(acc) {
            set.shift_remove(uuid);
            if set.is_empty() {
                entries.shift_remove(acc);
            }
        }
    }

    fn clear_account(&self, account_id: &str) {
        let acc = account_id.trim();
        if acc.is_empty() {
            return;
        }
        lock(&self.entries).shift_remove(acc);
    }
}

struct FileStoreState {
    loaded: bool,
    entries: IndexMap<String, IndexSet<String>>,
}

/// Atomic JSON-file implementation backed by [`OneFilePersist`]. Corrupt or unreadable files
/// degrade safely to an empty store without crashing startup or deletion paths.
pub struct FileProvisionalCloudDeleteStore {
    path: PathBuf,
    state: Mutex<FileStoreState>,
}

impl FileProvisionalCloudDeleteStore {
    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(user_dir.join(PROVISIONAL_DELETE_FILE_NAME))
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(FileStoreState {
                loaded: false,
                entries: IndexMap::new(),
            }),
        }
    }

    fn ensure_loaded_locked(&self, state: &mut FileStoreState) {
        if state.loaded {
            return;
        }
        state.loaded = true;
        if !self.path.exists() {
            return;
        }
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) => {
                error!(
                    path = %self.path.display(),
                    error = %err,
                    "Failed to read provisional cloud deletes; resetting to empty"
                );
                return;
            }
        };
        let snapshot: ProvisionalCloudDeleteSnapshot = match serde_json::from_str(&raw) {
            Ok(snap) => snap,
            Err(err) => {
                error!(
                    path = %self.path.display(),
                    error = %err,
                    "Failed to parse provisional cloud deletes; resetting to empty"
                );
                return;
            }
        };
        for (account_id, uuids) in snapshot.by_account {
            let acc = account_id.trim();
            if acc.is_empty() {
                continue;
            }
            let clean: IndexSet<String> = uuids
                .into_iter()
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty())
                .collect();
            if !clean.is_empty() {
                state.entries.insert(acc.to_owned(), clean);
            }
        }
    }

    fn flush_locked(&self, state: &FileStoreState) {
        if state.entries.is_empty() {
            if self.path.exists()
                && let Err(err) = std::fs::remove_file(&self.path)
            {
                error!(
                    path = %self.path.display(),
                    error = %err,
                    "Failed to remove empty provisional cloud deletes file"
                );
            }
            return;
        }
        let snapshot = ProvisionalCloudDeleteSnapshot {
            by_account: state
                .entries
                .iter()
                .map(|(acc, set)| (acc.clone(), set.iter().cloned().collect()))
                .collect(),
        };
        let bytes = match serde_json::to_vec(&snapshot) {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(
                    path = %self.path.display(),
                    error = %err,
                    "Failed to serialize provisional cloud deletes"
                );
                return;
            }
        };
        if let Err(err) = OneFilePersist::new(&self.path).save_private_bytes(&bytes) {
            error!(
                path = %self.path.display(),
                error = %err,
                "Failed to persist provisional cloud deletes"
            );
        }
    }
}

impl ProvisionalCloudDeleteStore for FileProvisionalCloudDeleteStore {
    fn add(&self, account_id: &str, paste_uuid: &str) {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        self.ensure_loaded_locked(&mut state);
        if state
            .entries
            .entry(acc.to_owned())
            .or_default()
            .insert(uuid.to_owned())
        {
            self.flush_locked(&state);
        }
    }

    fn list(&self, account_id: &str) -> Vec<String> {
        let acc = account_id.trim();
        if acc.is_empty() {
            return Vec::new();
        }
        let mut state = lock(&self.state);
        self.ensure_loaded_locked(&mut state);
        state
            .entries
            .get(acc)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn contains(&self, account_id: &str, paste_uuid: &str) -> bool {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return false;
        }
        let mut state = lock(&self.state);
        self.ensure_loaded_locked(&mut state);
        state.entries.get(acc).is_some_and(|set| set.contains(uuid))
    }

    fn remove(&self, account_id: &str, paste_uuid: &str) {
        let acc = account_id.trim();
        let uuid = paste_uuid.trim();
        if acc.is_empty() || uuid.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        self.ensure_loaded_locked(&mut state);
        let removed = if let Some(set) = state.entries.get_mut(acc) {
            let did = set.shift_remove(uuid);
            if set.is_empty() {
                state.entries.shift_remove(acc);
            }
            did
        } else {
            false
        };
        if removed {
            self.flush_locked(&state);
        }
    }

    fn clear_account(&self, account_id: &str) {
        let acc = account_id.trim();
        if acc.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        self.ensure_loaded_locked(&mut state);
        if state.entries.shift_remove(acc).is_some() {
            self.flush_locked(&state);
        }
    }
}
