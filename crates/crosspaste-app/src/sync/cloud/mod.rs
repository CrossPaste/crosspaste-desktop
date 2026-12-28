//! CrossPaste Cloud clipboard sync runtime (`CloudOutbox`, `CloudListener`,
//! `CloudRemoteIngestGuard`, `CloudSyncCoordinator`, and [`CloudSyncOutboundBridge`]).

pub mod bridge;
pub mod coordinator;
pub mod ingest_guard;
pub mod listener;
pub mod outbox;

pub use bridge::{CloudEnqueueOutcome, CloudSyncOutboundBridge, NoOpCloudSyncOutboundBridge};
pub use coordinator::CloudSyncCoordinator;
pub use ingest_guard::CloudRemoteIngestGuard;
pub use listener::{CloudListener, CloudListenerConfig};
pub use outbox::{CloudOutbox, CloudOutboxConfig};
