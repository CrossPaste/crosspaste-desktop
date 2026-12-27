//! The sync engine: ports of `app/.../sync/*` in crosspaste-desktop.

pub mod cloud;
mod file_pull_service;
pub mod file_push_service;
mod file_receive_destination;
pub mod files_index;
pub mod paste_pull_service;
pub mod paste_pull_trigger;
pub mod paste_receive;
pub mod paste_sync_queue;
pub mod paste_sync_service;
pub mod peer_router;
pub mod progress;
pub mod push_session_manager;
pub mod remote_paste_ingest;
pub mod source_icon_pull;
pub mod sync_device_manager;
pub mod sync_event;
pub mod sync_handler;
pub mod sync_manager;
pub mod sync_polling_manager;
pub mod sync_resolver;
pub mod target_planner;

pub use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
pub use remote_paste_ingest::{
    CloudIngestOutcome, LiveFileAdmission, NoOpRemoteIngestGuard, PulledFileLandingOptions,
    RemoteFilePushPrepare, RemoteIngestDecision, RemoteIngestGuard, RemoteOrigin,
    RemotePasteIngest, RemoteSuppressReason,
};
pub use target_planner::{SyncTargetPlanner, TargetSelection};

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod sans_io_boundary_tests {
    use std::path::Path;

    /// Pure Sans-I/O state-machine and policy modules across `pairing`, `sync`, and `routing/sync`.
    const SANS_IO_MODULES: &[&str] = &[
        "src/pairing/session_store/engine.rs",
        "src/pairing/protocol_service/state_machine.rs",
        "src/pairing/protocol_service/validation.rs",
        "src/sync/sync_resolver/candidate.rs",
        "src/sync/sync_resolver/state_machine.rs",
        "src/sync/paste_sync_service/policy.rs",
        "src/sync/peer_router.rs",
        "src/sync/sync_manager/policy.rs",
        "src/sync/target_planner.rs",
        "src/routing/sync/policy.rs",
    ];

    /// Forbidden I/O, async runtime, storage, HTTP framework, and wall-clock symbols that must
    /// never leak into the Sans-I/O modules (neither production code nor their unit tests).
    const FORBIDDEN_TOKENS: &[&str] = &[
        "tokio::",
        "async fn ",
        ".await",
        "axum::",
        "reqwest::",
        "SqlSyncRuntimeInfoDao",
        "SqlPasteDao",
        "SecureStore",
        "WsSessionManager",
        "PasteClient",
        "Instant::now",
        "SystemTime::now",
        "now_epoch_millis()",
        "crosspaste_core::time::",
    ];

    #[test]
    fn sans_io_modules_remain_free_of_async_network_storage_and_wall_clock_io() {
        let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut violations = Vec::new();
        for rel_path in SANS_IO_MODULES {
            let full_path = crate_root.join(rel_path);
            let source = std::fs::read_to_string(&full_path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", full_path.display()));
            for (line_idx, raw_line) in source.lines().enumerate() {
                let code_line = raw_line.split("//").next().unwrap_or("").trim();
                if code_line.is_empty() {
                    continue;
                }
                for token in FORBIDDEN_TOKENS {
                    if code_line.contains(token) {
                        violations.push(format!(
                            "{rel_path}:{} contains forbidden Sans-I/O token `{token}`: {code_line}",
                            line_idx + 1
                        ));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "Sans-I/O boundary violations detected:\n{}",
            violations.join("\n")
        );
    }
}
