//! Port of Kotlin `AppTokenService` + `QRCodeGenerator` for the Pairing Code QR screen.
//!
//! While active (the Pairing Code page is visible), generates a cryptographically random 6-digit
//! bearer token (`0..1_000_000`), encodes this device's live `SyncInfo` with that token using
//! Kotlin's `QRCodeGenerator.encodeSyncInfo` format, and rotates both every 30 seconds.
//! Outside an active session, [`QrTokenService::same_token`] always returns `false`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::net::qr_code;
use crosspaste_crypto::SpkiSha256;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::net::network_interface::NetworkInterfaceService;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::pairing::{Clock, lock};

/// Kotlin `AppTokenService` rotates the QR token every `100 * 300ms = 30s`.
pub const QR_TOKEN_LIFETIME_MILLIS: i64 = 30 * 1000;

/// Observable snapshot of the Pairing Code QR token state for UI shells.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QrTokenState {
    pub active: bool,
    pub payload: Option<String>,
    pub expires_at: i64,
}

#[derive(Default)]
struct Inner {
    active: bool,
    token: Option<i32>,
    expires_at: i64,
    expires_at_mono: Option<tokio::time::Instant>,
    generation: u64,
    rotation_task: Option<JoinHandle<()>>,
}

pub struct QrTokenService {
    network_interface_service: Arc<NetworkInterfaceService>,
    sync_info_factory: Arc<SyncInfoFactory>,
    local_tls_spki_sha256: Option<SpkiSha256>,
    lifetime_millis: i64,
    clock: Clock,
    inner: Mutex<Inner>,
    state_tx: watch::Sender<QrTokenState>,
}

impl QrTokenService {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        clock: Clock,
    ) -> Self {
        Self::with_lifetime(
            network_interface_service,
            sync_info_factory,
            QR_TOKEN_LIFETIME_MILLIS,
            clock,
        )
    }

    pub fn with_lifetime(
        network_interface_service: Arc<NetworkInterfaceService>,
        sync_info_factory: Arc<SyncInfoFactory>,
        lifetime_millis: i64,
        clock: Clock,
    ) -> Self {
        let (state_tx, _) = watch::channel(QrTokenState::default());
        Self {
            network_interface_service,
            sync_info_factory,
            local_tls_spki_sha256: None,
            lifetime_millis: lifetime_millis.max(1),
            clock,
            inner: Mutex::new(Inner::default()),
            state_tx,
        }
    }

    /// Attaches this device's TLS certificate SPKI SHA-256 fingerprint to generated QR payloads
    /// (`SyncInfo.appInfo.tlsCertSpkiSha256`) so v4 scanners can pin the server certificate on
    /// first contact.
    pub fn with_tls_spki_sha256(mut self, spki_sha256: SpkiSha256) -> Self {
        self.local_tls_spki_sha256 = Some(spki_sha256);
        self
    }

    pub fn subscribe(&self) -> watch::Receiver<QrTokenState> {
        self.state_tx.subscribe()
    }

    pub fn current_state(&self) -> QrTokenState {
        self.state_tx.borrow().clone()
    }

    /// True only when an active QR session is open, not expired, and `candidate` equals the
    /// currently displayed 6-digit token (Kotlin `AppTokenService.sameToken`).
    ///
    /// Checks expiry against the same monotonic [`tokio::time::Instant`] deadline used by the
    /// rotation loop so wall-clock jumps cannot prematurely reject a displayed QR code.
    pub fn same_token(&self, candidate: i32) -> bool {
        let inner = lock(&self.inner);
        inner.active
            && inner.token == Some(candidate)
            && inner
                .expires_at_mono
                .is_some_and(|deadline| tokio::time::Instant::now() <= deadline)
    }

    /// Starts (or keeps running) QR token generation and 30-second rotation while the Pairing Code
    /// screen is visible. Idempotent when already active.
    pub fn start(self: &Arc<Self>, runtime: &Handle) {
        let generation = {
            let mut inner = lock(&self.inner);
            if inner.active {
                return;
            }
            inner.active = true;
            inner.token = None;
            inner.expires_at = 0;
            inner.expires_at_mono = None;
            inner.generation = inner.generation.wrapping_add(1);
            if let Some(old_task) = inner.rotation_task.take() {
                old_task.abort();
            }
            inner.generation
        };

        // Mark active immediately (payload None -> UI shows LoadingSpinner until SyncInfo builds).
        self.state_tx.send_replace(QrTokenState {
            active: true,
            payload: None,
            expires_at: 0,
        });

        let weak = Arc::downgrade(self);
        let lifetime = Duration::from_millis(self.lifetime_millis as u64);
        let task = runtime.spawn(async move {
            loop {
                let Some(service) = weak.upgrade() else {
                    break;
                };
                let token = random_six_digit_token();
                let host_info_list = service
                    .network_interface_service
                    .get_current_use_network_interfaces()
                    .into_iter()
                    .map(|info| info.to_host_info())
                    .collect();
                let mut sync_info = service
                    .sync_info_factory
                    .create_sync_info(host_info_list)
                    .await;
                if let Some(spki) = service.local_tls_spki_sha256 {
                    sync_info.app_info.tls_cert_spki_sha256 = Some(spki.to_vec());
                }
                let payload = match qr_code::encode(&sync_info, token) {
                    Ok(payload) => payload,
                    Err(e) => {
                        tracing::error!("Failed to encode pairing QR payload: {e}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };

                let deadline = tokio::time::Instant::now() + lifetime;
                let published = {
                    let mut inner = lock(&service.inner);
                    if !inner.active || inner.generation != generation {
                        None
                    } else {
                        let expires_at = (service.clock)().saturating_add(service.lifetime_millis);
                        inner.token = Some(token);
                        inner.expires_at = expires_at;
                        inner.expires_at_mono = Some(deadline);
                        Some(QrTokenState {
                            active: true,
                            payload: Some(payload),
                            expires_at,
                        })
                    }
                };

                let Some(next_state) = published else {
                    break;
                };
                service.state_tx.send_replace(next_state);
                drop(service);

                tokio::time::sleep_until(deadline).await;
            }
        });

        let mut inner = lock(&self.inner);
        if inner.active && inner.generation == generation {
            inner.rotation_task = Some(task);
        } else {
            task.abort();
        }
    }

    /// Stops QR token rotation and invalidates the displayed token immediately.
    pub fn stop(&self) {
        let task = {
            let mut inner = lock(&self.inner);
            inner.active = false;
            inner.token = None;
            inner.expires_at = 0;
            inner.expires_at_mono = None;
            inner.generation = inner.generation.wrapping_add(1);
            inner.rotation_task.take()
        };
        if let Some(task) = task {
            task.abort();
        }
        self.state_tx.send_replace(QrTokenState::default());
    }
}

impl Drop for QrTokenService {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.inner).rotation_task.take() {
            task.abort();
        }
    }
}

/// Cryptographically uniform 6-digit integer in `0..1_000_000` via rejection sampling.
fn random_six_digit_token() -> i32 {
    const RANGE: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - (u32::MAX % RANGE);
    loop {
        let bytes = crosspaste_crypto::random_bytes(4);
        let value = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if value < LIMIT {
            return (value % RANGE) as i32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_info_factory::create_app_info;
    use crate::endpoint_info_factory::EndpointInfoFactory;
    use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceInfo};
    use crate::pairing::system_clock;
    use crosspaste_core::platform::Platform;

    fn test_service(lifetime_millis: i64) -> (Arc<QrTokenService>, watch::Sender<u16>) {
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: String::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(QrTokenService::with_lifetime(
            interfaces,
            sync_info_factory,
            lifetime_millis,
            system_clock(),
        ));
        (service, port_tx)
    }

    #[tokio::test]
    async fn inactive_service_rejects_every_token_and_start_emits_decodable_qr() {
        let (service, _port_tx) = test_service(30_000);
        assert!(!service.same_token(0));
        assert!(!service.same_token(123_456));

        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let state = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() {
                    return current;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("QR payload emitted");

        assert!(state.active);
        assert!(state.expires_at > 0);
        let payload = state.payload.as_deref().unwrap();
        let (sync_info, token) = qr_code::decode(payload).expect("valid Kotlin QR payload");
        assert_eq!(sync_info.app_info.app_instance_id, "local-id");
        assert_eq!(sync_info.endpoint_info.port, 54321);
        assert_eq!(sync_info.endpoint_info.host_info_list.len(), 1);
        assert_eq!(
            sync_info.endpoint_info.host_info_list[0].host_address,
            "192.168.1.42"
        );
        assert!((0..1_000_000).contains(&token));
        assert!(service.same_token(token));
        assert!(!service.same_token((token + 1) % 1_000_000));

        service.stop();
        assert!(!service.same_token(token));
        assert_eq!(service.current_state(), QrTokenState::default());
    }

    #[tokio::test]
    async fn rotates_token_and_payload_after_lifetime() {
        let (service, _port_tx) = test_service(60);
        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let first = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() {
                    return current;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("first QR payload");

        let second = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                rx.changed().await.unwrap();
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() && current.expires_at > first.expires_at {
                    return current;
                }
            }
        })
        .await
        .expect("rotated QR payload");

        let (_, second_token) = qr_code::decode(second.payload.as_deref().unwrap()).unwrap();
        assert!(service.same_token(second_token));
        service.stop();
    }

    #[tokio::test]
    async fn wall_clock_forward_jump_does_not_invalidate_active_qr_token() {
        let wall_clock = crate::pairing::test_clock::ManualClock::default();
        wall_clock.advance(1_700_000_000_000);
        let interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: String::new(),
            },
            Box::new(|| {
                vec![NetworkInterfaceInfo {
                    name: "en0".to_owned(),
                    host_address: "192.168.1.42".to_owned(),
                    network_prefix_length: 24,
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }),
        ));
        let (_port_tx, port_rx) = watch::channel(54321u16);
        let endpoint = EndpointInfoFactory::new(
            port_rx,
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15.0".to_owned(),
            },
        );
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            create_app_info("local-id".to_owned()),
            endpoint,
        ));
        let service = Arc::new(QrTokenService::with_lifetime(
            interfaces,
            sync_info_factory,
            30_000,
            wall_clock.clock(),
        ));
        let mut rx = service.subscribe();
        service.start(&Handle::current());

        let state = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let current = rx.borrow_and_update().clone();
                if current.payload.is_some() {
                    return current;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("QR payload emitted");
        let (_, token) = qr_code::decode(state.payload.as_deref().unwrap()).unwrap();

        // Simulate a 10-hour forward wall-clock jump (NTP / timezone / manual adjustment).
        wall_clock.advance(10 * 60 * 60 * 1000);
        assert!(service.same_token(token));
        service.stop();
    }
}
