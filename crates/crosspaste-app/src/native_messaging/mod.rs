//! Chrome Native Messaging Host registration, restricted state publication, 4-byte LE stdio
//! framing protocol, and same-machine extension conflict tracking.

mod protocol;
mod service;
#[cfg(test)]
mod tests;

pub use crosspaste_platform::process::is_process_alive;
pub use protocol::{
    ACCOUNT_FINGERPRINT_PREFIX, DEFAULT_CHROME_EXTENSION_IDS, DEV_CHROME_EXTENSION_IDS_ENV,
    DEV_EXTENSION_STATUS_DIR_NAME, DEV_STATE_FILE_NAME, DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV,
    EXTENSION_STATUS_DIR_NAME, EXTENSION_STATUS_TYPE, ExtensionConflictEvent, ExtensionStatusFrame,
    ExtensionStatusReport, HOST_NAME, HOST_STATUS_RUNNING, MANIFEST_FILE_NAME,
    MAX_INBOUND_FRAME_BYTES, MAX_OUTBOUND_FRAME_BYTES, NativeHostState, NativeHostStatusMessage,
    NativeMessagingManifest, STATE_FILE_NAME, build_manifest, build_manifest_json,
    compute_account_fingerprint, encode_native_message, evaluate_extension_conflict,
    extension_status_report_path, native_host_state_from_runtime, normalize_extension_id,
    parse_chrome_origin_extension_id, read_extension_status_report, read_native_host_state,
    read_native_message, resolve_allowed_extension_ids, write_native_message,
    write_restricted_json_atomic,
};
pub use service::{
    LINUX_MANIFEST_REL_DIRS, MACOS_MANIFEST_REL_DIRS, NativeMessagingHostService,
    NativeMessagingPlatform, WINDOWS_REGISTRY_KEYS, build_linux_appimage_wrapper_script,
    build_unix_fallback_bridge_script, build_windows_fallback_bridge_script,
    dev_native_host_pointer_dir, native_messaging_registration_disabled_by_env,
    should_register_native_messaging_host_for_env,
};
