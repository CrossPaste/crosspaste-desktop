//! Local CLI HTTP API server (`/cli/*`) over Unix domain socket (macOS/Linux) or loopback TCP
//! (Windows), 1:1 port of Kotlin `com.crosspaste.cli.*`.

pub mod api;
pub mod binary;
pub mod direct;
pub mod endpoint;
pub mod image_transcoder;
pub mod pairing;
pub mod pin_display;
pub mod routing;
pub mod server;
pub mod watch;

pub use binary::{
    NativeMessagingCliTarget, is_msix_payload_path, is_same_file, is_usable_cli_candidate,
    resolve_appimage_cli_binary, resolve_cli_binary_from_exe,
    resolve_cli_binary_from_exe_with_names, resolve_default_cli_binary,
    resolve_installable_cli_binary, resolve_native_messaging_cli_target,
};
pub use endpoint::{CliEndpoint, CliEndpointFile, dev_cli_endpoint_pointer_path};
pub use pairing::CliPairingService;
pub use routing::CliRouterState;
pub use server::CliServer;
