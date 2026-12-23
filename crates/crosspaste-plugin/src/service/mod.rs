//! Service (daemon/sidecar) plugin control protocol and lifecycle supervisor.

pub mod protocol;
pub mod supervisor;

pub use protocol::{
    BoundedLine, HostToPluginMessage, MAX_CONTROL_LINE_BYTES, PluginApiBootstrap,
    PluginNotifyLevel, PluginToHostMessage, ReportedServiceState, SERVICE_PROTOCOL_VERSION,
    ShutdownReason, read_bounded_line,
};
pub use supervisor::{
    MAX_STDERR_LINES, ServiceLifecycleState, ServicePluginNotification, ServicePluginRuntimeState,
    ServicePluginSupervisor, ServiceSupervisorTiming,
};
