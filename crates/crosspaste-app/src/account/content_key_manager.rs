//! Single-flight cache and secure storage coordinator for per-account CrossPaste Cloud
//! content keys (`GET /v1/account/content-key`).

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::cloud::SqlCloudSyncStore;
use tokio::sync::Mutex as AsyncMutex;
use tracing::{error, warn};

use crate::account::content_key::{CloudContentKey, CloudContentKeyStore};
use crate::account::sync_api::CloudSyncApi;
use crate::account::types::{CloudFailure, CloudResult};

/// Outcome of resolving a per-account AES-256-GCM content key for encryption or decryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentKeyResolution {
    Ready(CloudContentKey),
    SignedOut {
        code: String,
    },
    ClockSkew {
        server_time: i64,
    },
    /// Key lookup failed. When `failure.is_retryable()` is true (network/429/5xx), callers MUST
    /// NOT advance sync cursors or mark outbox items permanently failed.
    Failed(CloudFailure),
    /// Server returned a valid key whose `key_id` does not match the requested `expected_key_id`.
    KeyMismatch {
        expected_key_id: String,
        actual_key_id: String,
    },
}

/// Single-flight cache + secure storage coordinator for per-account CrossPaste Cloud content keys.
pub struct CloudContentKeyManager {
    sync_api: Arc<dyn CloudSyncApi>,
    content_key_store: Arc<dyn CloudContentKeyStore>,
    cloud_sync_store: Option<Arc<SqlCloudSyncStore>>,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    mutex: AsyncMutex<HashMap<String, CloudContentKey>>,
}

impl CloudContentKeyManager {
    pub fn new(
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_store: Arc<dyn CloudContentKeyStore>,
        cloud_sync_store: Option<Arc<SqlCloudSyncStore>>,
    ) -> Self {
        Self::with_clock(
            sync_api,
            content_key_store,
            cloud_sync_store,
            Arc::new(now_epoch_millis),
        )
    }

    pub fn with_clock(
        sync_api: Arc<dyn CloudSyncApi>,
        content_key_store: Arc<dyn CloudContentKeyStore>,
        cloud_sync_store: Option<Arc<SqlCloudSyncStore>>,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            sync_api,
            content_key_store,
            cloud_sync_store,
            clock_ms,
            mutex: AsyncMutex::new(HashMap::new()),
        }
    }

    pub async fn resolve_encrypt_key(&self, account_id: &str) -> ContentKeyResolution {
        self.resolve_key(account_id, None).await
    }

    pub async fn resolve_decrypt_key(
        &self,
        account_id: &str,
        expected_key_id: &str,
    ) -> ContentKeyResolution {
        let expected = expected_key_id.trim();
        self.resolve_key(account_id, (!expected.is_empty()).then_some(expected))
            .await
    }

    pub async fn clear_memory_cache(&self, account_id: Option<&str>) {
        let mut cache = self.mutex.lock().await;
        match account_id {
            Some(id) => {
                cache.remove(id.trim());
            }
            None => cache.clear(),
        }
    }

    async fn resolve_key(
        &self,
        account_id: &str,
        expected_key_id: Option<&str>,
    ) -> ContentKeyResolution {
        let account_id = account_id.trim();
        if account_id.is_empty() {
            return ContentKeyResolution::Failed(CloudFailure::invalid_request(Some(
                "Blank accountId for cloud content key resolution".to_owned(),
            )));
        }

        let mut cache = self.mutex.lock().await;
        if let Some(in_memory) = cache.get(account_id)
            && in_memory.is_valid()
            && expected_key_id.is_none_or(|want| in_memory.key_id == want)
        {
            return ContentKeyResolution::Ready(in_memory.clone());
        }

        let stored = {
            let store = Arc::clone(&self.content_key_store);
            let acc = account_id.to_owned();
            tokio::task::spawn_blocking(move || store.load(&acc))
                .await
                .ok()
                .flatten()
        };
        if let Some(stored) = stored
            && stored.is_valid()
            && expected_key_id.is_none_or(|want| stored.key_id == want)
        {
            cache.insert(account_id.to_owned(), stored.clone());
            return ContentKeyResolution::Ready(stored);
        }

        match self.sync_api.get_content_key().await {
            CloudResult::Ok(key) => {
                if !key.is_valid() {
                    return ContentKeyResolution::Failed(CloudFailure {
                        status: None,
                        code: Some("invalid_content_key".to_owned()),
                        message: Some("Fetched cloud content key failed validation".to_owned()),
                        ..CloudFailure::default()
                    });
                }
                cache.insert(account_id.to_owned(), key.clone());
                let saved = {
                    let store = Arc::clone(&self.content_key_store);
                    let acc = account_id.to_owned();
                    let key_clone = key.clone();
                    tokio::task::spawn_blocking(move || store.save(&acc, &key_clone))
                        .await
                        .unwrap_or(false)
                };
                if !saved {
                    error!(
                        key_id = %key.key_id,
                        "Could not persist cloud content key; continuing in memory"
                    );
                }
                if let Some(store) = &self.cloud_sync_store {
                    let store = Arc::clone(store);
                    let acc = account_id.to_owned();
                    let key_id_owned = key.key_id.clone();
                    let now = (self.clock_ms)();
                    if let Ok(Err(err)) = tokio::task::spawn_blocking(move || {
                        store
                            .sync_state()
                            .update_active_key_id(&acc, Some(&key_id_owned), now)
                    })
                    .await
                    {
                        warn!(
                            key_id = %key.key_id,
                            error = %err,
                            "Failed to record activeKeyId in CloudSyncStateDao"
                        );
                    }
                }
                if let Some(expected) = expected_key_id
                    && key.key_id != expected
                {
                    ContentKeyResolution::KeyMismatch {
                        expected_key_id: expected.to_owned(),
                        actual_key_id: key.key_id,
                    }
                } else {
                    ContentKeyResolution::Ready(key)
                }
            }
            CloudResult::SignedOut { code } => ContentKeyResolution::SignedOut { code },
            CloudResult::ClockSkew { server_time } => {
                ContentKeyResolution::ClockSkew { server_time }
            }
            CloudResult::Failed(failure) => ContentKeyResolution::Failed(failure),
        }
    }
}
