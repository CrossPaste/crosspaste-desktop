//! Port of Kotlin `PairingVersionCoordinator`: serializes protocol selection for one peer so
//! QR bearer trust (`/sync/trust`) cannot complete concurrently with the creation of a Pairing v3
//! session (`/sync/pairing/v3/intent`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedMutexGuard};

const STRIPE_COUNT: usize = 64;

/// Striped per-peer async mutex shared by `/sync/trust` and `/sync/pairing/v3/intent`.
pub struct PairingVersionCoordinator {
    stripes: Vec<Arc<Mutex<()>>>,
}

impl Default for PairingVersionCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingVersionCoordinator {
    pub fn new() -> Self {
        Self {
            stripes: (0..STRIPE_COUNT)
                .map(|_| Arc::new(Mutex::new(())))
                .collect(),
        }
    }

    /// Acquires the per-peer lock for `app_instance_id`.
    pub async fn lock_peer(&self, app_instance_id: &str) -> OwnedMutexGuard<()> {
        let mut hasher = DefaultHasher::new();
        app_instance_id.hash(&mut hasher);
        let index = (hasher.finish() as usize) % self.stripes.len();
        self.stripes[index].clone().lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn serializes_concurrent_work_for_the_same_peer() {
        let coordinator = Arc::new(PairingVersionCoordinator::new());
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));

        let mut tasks = Vec::new();
        for _ in 0..8 {
            let coordinator = coordinator.clone();
            let in_flight = in_flight.clone();
            let max_in_flight = max_in_flight.clone();
            tasks.push(tokio::spawn(async move {
                let _guard = coordinator.lock_peer("peer-a").await;
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
            }));
        }

        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
    }
}
