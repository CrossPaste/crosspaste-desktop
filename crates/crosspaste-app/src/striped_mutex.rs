//! Port of Kotlin `StripedMutex`: a fixed set of async mutexes picked by a key's hash, so work
//! on one key is serialized without a lock per key.

use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::Arc;

use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

const DEFAULT_STRIPE_COUNT: usize = 32;

pub struct StripedMutex {
    mutexes: Vec<Arc<Mutex<()>>>,
    hasher: RandomState,
}

impl Default for StripedMutex {
    fn default() -> Self {
        Self::new(DEFAULT_STRIPE_COUNT)
    }
}

impl StripedMutex {
    pub fn new(stripe_count: usize) -> Self {
        Self {
            mutexes: (0..stripe_count)
                .map(|_| Arc::new(Mutex::new(())))
                .collect(),
            hasher: RandomState::new(),
        }
    }

    pub async fn lock(&self, key: &(impl Hash + ?Sized)) -> MutexGuard<'_, ()> {
        self.stripe(key).lock().await
    }

    pub async fn lock_owned(&self, key: &(impl Hash + ?Sized)) -> OwnedMutexGuard<()> {
        self.stripe(key).clone().lock_owned().await
    }

    fn stripe(&self, key: &(impl Hash + ?Sized)) -> &Arc<Mutex<()>> {
        let index = self.hasher.hash_one(key) as usize % self.mutexes.len();
        &self.mutexes[index]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn work_on_one_key_is_serialized() {
        let striped = Arc::new(StripedMutex::default());
        let inside = Arc::new(AtomicUsize::new(0));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let (striped, inside) = (striped.clone(), inside.clone());
                tokio::spawn(async move {
                    let _guard = striped.lock("device").await;
                    assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    inside.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
    }
}
