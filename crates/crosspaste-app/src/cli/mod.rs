//! Local CLI HTTP API server (`/cli/*`) over Unix domain socket (macOS/Linux) or loopback TCP
//! (Windows), 1:1 port of Kotlin `com.crosspaste.cli.*`.

pub mod api;
pub mod direct;
pub mod editor;
pub mod endpoint;
pub mod image_transcoder;
pub mod pairing;
pub mod pin_display;
pub mod plugin_api;
pub mod plugin_routing;
pub mod plugins;
pub mod routing;
pub mod server;
pub mod watch;

pub use endpoint::{CliEndpoint, CliEndpointFile, dev_cli_endpoint_pointer_path};
pub use pairing::CliPairingService;
pub use plugin_routing::PluginRouterState;
pub use routing::CliRouterState;
pub use server::CliServer;
