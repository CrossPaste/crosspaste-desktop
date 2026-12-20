//! Linux active application resolution, running-app enumeration, and Wayland fullscreen
//! detection across X11, Hyprland IPC, Sway IPC, Niri IPC, `zwlr_foreign_toplevel_management_v1`,
//! and XWayland.
//!
//! Ported and extended from Kotlin `LinuxActiveAppResolver.kt`, `HyprlandActiveAppResolver.kt`,
//! and `SwayActiveAppResolver.kt`.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tracing::{debug, info, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, InputFocus, Window};
use x11rb::rust_connection::RustConnection;

use crate::pasteboard::FullscreenState;

use super::wayland_toplevel::WaylandToplevelMonitor;

const IPC_IO_TIMEOUT: Duration = Duration::from_millis(500);
const HYPRLAND_MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
const SWAY_MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
const NIRI_MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
const SWAY_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const SWAY_GET_TREE: u32 = 4;

/// The focused Linux application resolved for a clipboard change.
///
/// `x11_window` is `Some` only when resolved through X11 (`_NET_ACTIVE_WINDOW`), allowing
/// `_NET_WM_ICON` extraction; Wayland-resolved apps fall back to freedesktop desktop-entry
/// icon lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxActiveApp {
    pub app_name: String,
    pub x11_window: Option<Window>,
}

/// Returns whether the environment indicates a Wayland session (matching Kotlin
/// `LinuxActiveAppResolver.isWaylandSession`).
pub fn is_wayland_session<F>(get_env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(session_type) = get_env("XDG_SESSION_TYPE")
        && session_type.trim().eq_ignore_ascii_case("wayland")
    {
        return true;
    }
    get_env("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
}

/// Strategy for querying the currently focused Linux application, running Wayland apps, and
/// Wayland fullscreen state.
#[derive(Debug, Clone)]
pub enum ActiveAppResolver {
    Hyprland {
        socket_path: PathBuf,
    },
    Sway {
        socket_path: PathBuf,
    },
    Niri {
        socket_path: PathBuf,
        toplevel: Option<Arc<WaylandToplevelMonitor>>,
    },
    WaylandToplevel {
        monitor: Arc<WaylandToplevelMonitor>,
    },
    X11 {
        guard_against_stale_focus: bool,
    },
}

impl ActiveAppResolver {
    /// Selects the best resolver for the current process environment, probing Wayland
    /// `zwlr_foreign_toplevel_management_v1` when running on a Wayland compositor without
    /// dedicated Hyprland/Sway IPC (and attaching it to Niri for fullscreen state).
    pub fn detect_current() -> Self {
        match Self::detect(|key| std::env::var(key).ok()) {
            Self::Niri { socket_path, .. } => {
                let toplevel = WaylandToplevelMonitor::try_start().map(Arc::new);
                Self::Niri {
                    socket_path,
                    toplevel,
                }
            }
            Self::X11 {
                guard_against_stale_focus: true,
            } => {
                if let Some(monitor) = WaylandToplevelMonitor::try_start() {
                    info!(
                        "Active app resolver: Wayland foreign-toplevel (zwlr_foreign_toplevel_management_v1)"
                    );
                    Self::WaylandToplevel {
                        monitor: Arc::new(monitor),
                    }
                } else {
                    info!(
                        "Active app resolver: X11 via XWayland (focus-guarded); \
                         native Wayland windows cannot be identified on this compositor"
                    );
                    Self::X11 {
                        guard_against_stale_focus: true,
                    }
                }
            }
            other => other,
        }
    }

    /// Deterministic resolver selection from an injected environment lookup (does not open live
    /// Wayland sockets; used by unit tests and as the first stage of [`Self::detect_current`]).
    pub fn detect<F>(get_env: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if !is_wayland_session(&get_env) {
            info!("Active app resolver: X11 (X11 session)");
            return Self::X11 {
                guard_against_stale_focus: false,
            };
        }
        if let Some(socket_path) = detect_hyprland_socket(&get_env) {
            info!("Active app resolver: Hyprland IPC");
            return Self::Hyprland { socket_path };
        }
        if let Some(socket_path) = detect_sway_socket(&get_env) {
            info!("Active app resolver: Sway IPC");
            return Self::Sway { socket_path };
        }
        if let Some(socket_path) = detect_niri_socket(&get_env) {
            info!("Active app resolver: Niri IPC");
            return Self::Niri {
                socket_path,
                toplevel: None,
            };
        }
        Self::X11 {
            guard_against_stale_focus: true,
        }
    }

    /// Queries the currently focused application, returning `None` if unavailable or withdrawn.
    pub fn get_active_app(&self) -> Option<LinuxActiveApp> {
        match self {
            Self::Hyprland { socket_path } => query_hyprland_active_app(socket_path),
            Self::Sway { socket_path } => query_sway_active_app(socket_path),
            Self::Niri {
                socket_path,
                toplevel,
            } => query_niri_active_app(socket_path).or_else(|| {
                toplevel
                    .as_deref()
                    .and_then(WaylandToplevelMonitor::active_app_id)
                    .map(|app_name| LinuxActiveApp {
                        app_name,
                        x11_window: None,
                    })
            }),
            Self::WaylandToplevel { monitor } => {
                if monitor.is_alive() {
                    monitor.active_app_id().map(|app_name| LinuxActiveApp {
                        app_name,
                        x11_window: None,
                    })
                } else {
                    query_x11_active_app(true)
                }
            }
            Self::X11 {
                guard_against_stale_focus,
            } => query_x11_active_app(*guard_against_stale_focus),
        }
    }

    /// Lists distinct, sorted running Wayland application identifiers (excluding CrossPaste
    /// itself) for Source Control candidate selection.
    ///
    /// Returns an empty list on X11-only resolvers because the GTK shell merges `_NET_CLIENT_LIST`
    /// directly.
    pub fn list_running_apps(&self, own_pid: u32, own_app_id: &str) -> Vec<String> {
        match self {
            Self::Hyprland { socket_path } => {
                query_hyprland_running_apps(socket_path, own_pid, own_app_id)
            }
            Self::Sway { socket_path } => query_sway_running_apps(socket_path, own_pid, own_app_id),
            Self::Niri {
                socket_path,
                toplevel,
            } => {
                let apps = query_niri_running_apps(socket_path, own_pid, own_app_id);
                if !apps.is_empty() {
                    apps
                } else {
                    toplevel
                        .as_deref()
                        .map(|mon| mon.running_app_ids(Some(own_app_id)))
                        .unwrap_or_default()
                }
            }
            Self::WaylandToplevel { monitor } => monitor.running_app_ids(Some(own_app_id)),
            Self::X11 { .. } => Vec::new(),
        }
    }

    /// Probes whether a non-CrossPaste Wayland fullscreen window is currently active,
    /// distinguishing transient compositor IPC errors from sessions that do not expose
    /// fullscreen state.
    pub fn wayland_fullscreen_state(&self, own_pid: u32, own_app_id: &str) -> FullscreenState {
        match self {
            Self::Hyprland { socket_path } => {
                match query_hyprland_fullscreen_active(socket_path, own_pid, own_app_id) {
                    Some(true) => FullscreenState::Active,
                    Some(false) => FullscreenState::Inactive,
                    None => FullscreenState::TransientError,
                }
            }
            Self::Sway { socket_path } => {
                match query_sway_fullscreen_active(socket_path, own_pid, own_app_id) {
                    Some(true) => FullscreenState::Active,
                    Some(false) => FullscreenState::Inactive,
                    None => FullscreenState::TransientError,
                }
            }
            Self::Niri { toplevel, .. } => match toplevel.as_deref() {
                Some(mon) if mon.is_alive() => {
                    if mon.has_fullscreen_window(Some(own_app_id)) {
                        FullscreenState::Active
                    } else {
                        FullscreenState::Inactive
                    }
                }
                _ => FullscreenState::Unsupported,
            },
            Self::WaylandToplevel { monitor } => {
                if !monitor.is_alive() {
                    FullscreenState::Unsupported
                } else if monitor.has_fullscreen_window(Some(own_app_id)) {
                    FullscreenState::Active
                } else {
                    FullscreenState::Inactive
                }
            }
            Self::X11 { .. } => FullscreenState::Unsupported,
        }
    }
}

fn detect_hyprland_socket<F>(get_env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let sig = get_env("HYPRLAND_INSTANCE_SIGNATURE")?;
    if sig.trim().is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    if let Some(runtime_dir) = get_env("XDG_RUNTIME_DIR")
        && !runtime_dir.trim().is_empty()
    {
        candidates.push(PathBuf::from(format!(
            "{runtime_dir}/hypr/{sig}/.socket.sock"
        )));
    }
    candidates.push(PathBuf::from(format!("/tmp/hypr/{sig}/.socket.sock")));
    candidates.into_iter().find(|p| p.exists())
}

fn detect_sway_socket<F>(get_env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let raw = get_env("SWAYSOCK")?;
    if raw.trim().is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    path.exists().then_some(path)
}

fn detect_niri_socket<F>(get_env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let raw = get_env("NIRI_SOCKET")?;
    if raw.trim().is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    path.exists().then_some(path)
}

fn is_self_app(pid: Option<u64>, app_name: &str, own_pid: u32, own_app_id: &str) -> bool {
    if pid.is_some_and(|p| p == u64::from(own_pid)) {
        return true;
    }
    !own_app_id.is_empty() && app_name.eq_ignore_ascii_case(own_app_id)
}

// ---- Hyprland IPC ----

fn query_hyprland_ipc(socket_path: &Path, command: &[u8]) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path)
        .inspect_err(|e| warn!("Failed to connect to Hyprland IPC socket: {e}"))
        .ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
    stream.write_all(command).ok()?;
    let mut buf = Vec::new();
    let _ = stream
        .take(HYPRLAND_MAX_REPLY_BYTES as u64)
        .read_to_end(&mut buf);
    String::from_utf8(buf).ok()
}

fn query_hyprland_active_app(socket_path: &Path) -> Option<LinuxActiveApp> {
    let reply = query_hyprland_ipc(socket_path, b"j/activewindow")?;
    let app_name = parse_hyprland_active_window_class(&reply)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: None,
    })
}

fn query_hyprland_running_apps(socket_path: &Path, own_pid: u32, own_app_id: &str) -> Vec<String> {
    let Some(reply) = query_hyprland_ipc(socket_path, b"j/clients") else {
        return Vec::new();
    };
    parse_hyprland_running_app_classes(&reply, own_pid, own_app_id)
}

fn query_hyprland_fullscreen_active(
    socket_path: &Path,
    own_pid: u32,
    own_app_id: &str,
) -> Option<bool> {
    let reply = query_hyprland_ipc(socket_path, b"j/activewindow")?;
    parse_hyprland_active_window_fullscreen(&reply, own_pid, own_app_id)
}

/// Extracts the `"class"` field from a Hyprland `j/activewindow` JSON reply.
pub fn parse_hyprland_active_window_class(reply: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(reply).ok()?;
    let class = parsed.get("class")?.as_str()?.trim();
    if class.is_empty() {
        None
    } else {
        Some(class.to_owned())
    }
}

/// Extracts deduplicated, sorted non-empty `"class"` names from a Hyprland `j/clients` JSON reply,
/// excluding CrossPaste's own PID and `app_id`.
pub fn parse_hyprland_running_app_classes(
    reply: &str,
    own_pid: u32,
    own_app_id: &str,
) -> Vec<String> {
    let Ok(Value::Array(clients)) = serde_json::from_str::<Value>(reply) else {
        return Vec::new();
    };
    let mut names = BTreeSet::new();
    for client in clients {
        let pid = client.get("pid").and_then(Value::as_u64);
        let Some(class) = client.get("class").and_then(Value::as_str) else {
            continue;
        };
        let trimmed = class.trim();
        if trimmed.is_empty() || is_self_app(pid, trimmed, own_pid, own_app_id) {
            continue;
        }
        names.insert(trimmed.to_owned());
    }
    names.into_iter().collect()
}

/// Returns whether a Hyprland `j/activewindow` JSON reply describes another application's
/// fullscreen window.
///
/// Hyprland represents `"fullscreen"` as a boolean on older versions and as an integer bitmask
/// (`0 = none`, `1 = maximize`, `2 = fullscreen`, `3 = maximize | fullscreen`) on >= 0.42.
pub fn parse_hyprland_active_window_fullscreen(
    reply: &str,
    own_pid: u32,
    own_app_id: &str,
) -> Option<bool> {
    let parsed: Value = serde_json::from_str(reply).ok()?;
    if !parsed.is_object() {
        return None;
    }
    let pid = parsed.get("pid").and_then(Value::as_u64);
    let class = parsed
        .get("class")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if is_self_app(pid, class, own_pid, own_app_id) {
        return Some(false);
    }
    let is_fullscreen = match parsed.get("fullscreen") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v >= 2),
        _ => false,
    };
    Some(is_fullscreen)
}

// ---- Sway IPC ----

fn query_sway_tree(socket_path: &Path) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path)
        .inspect_err(|e| warn!("Failed to connect to Sway IPC socket: {e}"))
        .ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    let mut req = [0u8; 14];
    req[..6].copy_from_slice(SWAY_IPC_MAGIC);
    req[6..10].copy_from_slice(&0u32.to_le_bytes());
    req[10..14].copy_from_slice(&SWAY_GET_TREE.to_le_bytes());
    stream.write_all(&req).ok()?;

    let mut header = [0u8; 14];
    stream.read_exact(&mut header).ok()?;
    if &header[..6] != SWAY_IPC_MAGIC {
        warn!("Sway IPC reply has invalid magic");
        return None;
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    if len == 0 || len > SWAY_MAX_REPLY_BYTES {
        warn!("Sway IPC reply has implausible length {len}");
        return None;
    }

    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).ok()?;
    String::from_utf8(payload).ok()
}

fn query_sway_active_app(socket_path: &Path) -> Option<LinuxActiveApp> {
    let tree_json = query_sway_tree(socket_path)?;
    let app_name = parse_sway_focused_app_name(&tree_json)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: None,
    })
}

fn query_sway_running_apps(socket_path: &Path, own_pid: u32, own_app_id: &str) -> Vec<String> {
    let Some(tree_json) = query_sway_tree(socket_path) else {
        return Vec::new();
    };
    parse_sway_running_app_names(&tree_json, own_pid, own_app_id)
}

fn query_sway_fullscreen_active(
    socket_path: &Path,
    own_pid: u32,
    own_app_id: &str,
) -> Option<bool> {
    let tree_json = query_sway_tree(socket_path)?;
    parse_sway_fullscreen_active(&tree_json, own_pid, own_app_id)
}

fn sway_node_app_name(node: &Value) -> Option<String> {
    if let Some(app_id) = node.get("app_id").and_then(Value::as_str) {
        let trimmed = app_id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(class) = node
        .get("window_properties")
        .and_then(|props| props.get("class"))
        .and_then(Value::as_str)
    {
        let trimmed = class.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Finds the `focused: true` node in a Sway `GET_TREE` JSON reply and returns its `app_id` or
/// `window_properties.class`.
pub fn parse_sway_focused_app_name(tree_json: &str) -> Option<String> {
    let root: Value = serde_json::from_str(tree_json).ok()?;
    let node = find_sway_focused_node(&root)?;
    sway_node_app_name(node)
}

/// Collects deduplicated, sorted non-empty `app_id` / `window_properties.class` names from a
/// Sway `GET_TREE` JSON reply, excluding CrossPaste's own PID and `app_id`.
pub fn parse_sway_running_app_names(
    tree_json: &str,
    own_pid: u32,
    own_app_id: &str,
) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<Value>(tree_json) else {
        return Vec::new();
    };
    let mut names = BTreeSet::new();
    collect_sway_running_apps(&root, own_pid, own_app_id, &mut names);
    names.into_iter().collect()
}

fn collect_sway_running_apps(
    node: &Value,
    own_pid: u32,
    own_app_id: &str,
    out: &mut BTreeSet<String>,
) {
    if let Some(app_name) = sway_node_app_name(node) {
        let pid = node.get("pid").and_then(Value::as_u64);
        if !is_self_app(pid, &app_name, own_pid, own_app_id) {
            out.insert(app_name);
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                collect_sway_running_apps(child, own_pid, own_app_id, out);
            }
        }
    }
}

/// Returns whether a Sway `GET_TREE` JSON reply has another application's fullscreen window or
/// fullscreen container active.
///
/// Per Sway's `ipc-json.c`, `"workspace"` nodes always carry `"fullscreen_mode": 1` even when
/// empty, while container-group fullscreen sets `"fullscreen_mode"` (`1` or `2`) on a `"con"` or
/// `"floating_con"` ancestor of the focused leaf window.
pub fn parse_sway_fullscreen_active(
    tree_json: &str,
    own_pid: u32,
    own_app_id: &str,
) -> Option<bool> {
    let root: Value = serde_json::from_str(tree_json).ok()?;
    if let Some(focused_fs) = find_sway_focused_fullscreen(&root, false, own_pid, own_app_id) {
        return Some(focused_fs);
    }
    Some(has_visible_sway_fullscreen(&root, own_pid, own_app_id))
}

fn is_sway_window_container(node: &Value) -> bool {
    match node.get("type").and_then(Value::as_str) {
        Some("con" | "floating_con") => true,
        Some(_) => false,
        // Fallback for minimal synthetic trees that omit `type`.
        None => sway_node_app_name(node).is_some(),
    }
}

fn sway_node_has_fullscreen_mode(node: &Value) -> bool {
    node.get("fullscreen_mode")
        .and_then(Value::as_i64)
        .is_some_and(|m| m != 0)
}

fn find_sway_focused_fullscreen(
    node: &Value,
    ancestor_fullscreen: bool,
    own_pid: u32,
    own_app_id: &str,
) -> Option<bool> {
    let is_window_con = is_sway_window_container(node);
    let node_pid = node.get("pid").and_then(Value::as_u64);
    let node_name = sway_node_app_name(node);
    let node_is_self = node_name
        .as_deref()
        .is_some_and(|name| is_self_app(node_pid, name, own_pid, own_app_id))
        || node_pid.is_some_and(|p| p == u64::from(own_pid));

    let next_ancestor_fs = ancestor_fullscreen
        || (is_window_con && !node_is_self && sway_node_has_fullscreen_mode(node));

    if node.get("focused").and_then(Value::as_bool) == Some(true) {
        if !is_window_con || node_is_self {
            return Some(false);
        }
        return Some(next_ancestor_fs);
    }

    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                if let Some(result) =
                    find_sway_focused_fullscreen(child, next_ancestor_fs, own_pid, own_app_id)
                {
                    return Some(result);
                }
            }
        }
    }
    None
}

fn has_visible_sway_fullscreen(node: &Value, own_pid: u32, own_app_id: &str) -> bool {
    if is_sway_window_container(node)
        && sway_node_has_fullscreen_mode(node)
        && node.get("visible").and_then(Value::as_bool) == Some(true)
    {
        let pid = node.get("pid").and_then(Value::as_u64);
        let name = sway_node_app_name(node).unwrap_or_default();
        if !is_self_app(pid, &name, own_pid, own_app_id) {
            return true;
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                if has_visible_sway_fullscreen(child, own_pid, own_app_id) {
                    return true;
                }
            }
        }
    }
    false
}

fn find_sway_focused_node(node: &Value) -> Option<&Value> {
    if node.get("focused").and_then(Value::as_bool) == Some(true) {
        return Some(node);
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                if let Some(found) = find_sway_focused_node(child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

// ---- Niri IPC ----

fn query_niri_ipc(socket_path: &Path, request_line: &[u8]) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path)
        .inspect_err(|e| warn!("Failed to connect to Niri IPC socket: {e}"))
        .ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
    stream.write_all(request_line).ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream.take(NIRI_MAX_REPLY_BYTES as u64));
    let mut line = String::new();
    let n = reader.read_line(&mut line).ok()?;
    if n == 0 {
        return None;
    }
    Some(line)
}

fn query_niri_active_app(socket_path: &Path) -> Option<LinuxActiveApp> {
    let reply = query_niri_ipc(socket_path, b"\"FocusedWindow\"\n")?;
    let app_name = parse_niri_focused_window_app_id(&reply)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: None,
    })
}

fn query_niri_running_apps(socket_path: &Path, own_pid: u32, own_app_id: &str) -> Vec<String> {
    let Some(reply) = query_niri_ipc(socket_path, b"\"Windows\"\n") else {
        return Vec::new();
    };
    parse_niri_running_app_ids(&reply, own_pid, own_app_id)
}

/// Extracts `Ok.FocusedWindow.app_id` from a Niri `"FocusedWindow"` IPC JSON reply.
pub fn parse_niri_focused_window_app_id(reply: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(reply).ok()?;
    let app_id = parsed
        .get("Ok")?
        .get("FocusedWindow")?
        .get("app_id")?
        .as_str()?
        .trim();
    if app_id.is_empty() {
        None
    } else {
        Some(app_id.to_owned())
    }
}

/// Extracts deduplicated, sorted non-empty `app_id`s from a Niri `"Windows"` IPC JSON reply,
/// excluding CrossPaste's own PID and `app_id`.
pub fn parse_niri_running_app_ids(reply: &str, own_pid: u32, own_app_id: &str) -> Vec<String> {
    let Ok(parsed) = serde_json::from_str::<Value>(reply) else {
        return Vec::new();
    };
    let Some(windows) = parsed
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut names = BTreeSet::new();
    for win in windows {
        let pid = win.get("pid").and_then(Value::as_u64);
        let Some(app_id) = win.get("app_id").and_then(Value::as_str) else {
            continue;
        };
        let trimmed = app_id.trim();
        if trimmed.is_empty() || is_self_app(pid, trimmed, own_pid, own_app_id) {
            continue;
        }
        names.insert(trimmed.to_owned());
    }
    names.into_iter().collect()
}

// ---- X11 / XWayland ----

fn query_x11_active_app(guard_against_stale_focus: bool) -> Option<LinuxActiveApp> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    if guard_against_stale_focus {
        let focus = conn.get_input_focus().ok()?.reply().ok()?;
        let none_win: Window = InputFocus::NONE.into();
        let pointer_root: Window = InputFocus::POINTER_ROOT.into();
        if focus.focus == none_win || focus.focus == pointer_root {
            debug!("X input focus withdrawn (Wayland window focused), no source");
            return None;
        }
    }

    let root = conn.setup().roots.get(screen_num)?.root;
    let active_atom = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let active_reply = conn
        .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let window = active_reply.value32()?.next()?;
    if window == 0 {
        return None;
    }

    let wm_class_reply = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    let app_name = parse_wm_class(&wm_class_reply.value)?;
    Some(LinuxActiveApp {
        app_name,
        x11_window: Some(window),
    })
}

/// Parses an X11 `WM_CLASS` property (`<instance>\0<class>\0`), returning `<class>` (falling back
/// to `<instance>` if `<class>` is absent or empty).
pub fn parse_wm_class(bytes: &[u8]) -> Option<String> {
    let mut parts = bytes.split(|&b| b == 0);
    let instance = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    let class = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    class.or(instance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wayland_session_from_env() {
        assert!(is_wayland_session(|k| match k {
            "XDG_SESSION_TYPE" => Some("wayland".into()),
            _ => None,
        }));
        assert!(is_wayland_session(|k| match k {
            "WAYLAND_DISPLAY" => Some("wayland-0".into()),
            _ => None,
        }));
        assert!(!is_wayland_session(|k| match k {
            "XDG_SESSION_TYPE" => Some("x11".into()),
            "DISPLAY" => Some(":0".into()),
            _ => None,
        }));
    }

    #[test]
    fn detects_niri_socket_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("niri.sock");
        std::fs::write(&sock, b"").unwrap();
        let sock_str = sock.to_string_lossy().into_owned();

        let resolver = ActiveAppResolver::detect(|k| match k {
            "XDG_SESSION_TYPE" => Some("wayland".into()),
            "NIRI_SOCKET" => Some(sock_str.clone()),
            _ => None,
        });
        assert!(matches!(resolver, ActiveAppResolver::Niri { .. }));
    }

    #[test]
    fn parses_hyprland_active_window_clients_and_fullscreen() {
        assert_eq!(
            parse_hyprland_active_window_class(r#"{"class":"firefox","title":"Docs"}"#).as_deref(),
            Some("firefox")
        );
        assert_eq!(parse_hyprland_active_window_class("{}"), None);
        assert_eq!(parse_hyprland_active_window_class("Invalid"), None);

        let clients = r#"[
            {"class":"firefox","pid":100},
            {"class":"com.crosspaste.desktop","pid":200},
            {"class":"Alacritty","pid":999},
            {"class":"Code","pid":300},
            {"class":"firefox","pid":101}
        ]"#;
        assert_eq!(
            parse_hyprland_running_app_classes(clients, 999, "com.crosspaste.desktop"),
            vec!["Code".to_owned(), "firefox".to_owned()]
        );

        // Hyprland >= 0.42 integer fullscreen bitmask (1 = maximize, 2 = fullscreen, 3 = both)
        assert_eq!(
            parse_hyprland_active_window_fullscreen(
                r#"{"class":"mpv","pid":42,"fullscreen":2}"#,
                999,
                "com.crosspaste.desktop"
            ),
            Some(true)
        );
        assert_eq!(
            parse_hyprland_active_window_fullscreen(
                r#"{"class":"firefox","pid":42,"fullscreen":1}"#,
                999,
                "com.crosspaste.desktop"
            ),
            Some(false)
        );
        // Legacy boolean fullscreen
        assert_eq!(
            parse_hyprland_active_window_fullscreen(
                r#"{"class":"mpv","pid":42,"fullscreen":true}"#,
                999,
                "com.crosspaste.desktop"
            ),
            Some(true)
        );
        // Self-owned fullscreen window is excluded
        assert_eq!(
            parse_hyprland_active_window_fullscreen(
                r#"{"class":"com.crosspaste.desktop","pid":999,"fullscreen":2}"#,
                999,
                "com.crosspaste.desktop"
            ),
            Some(false)
        );
    }

    #[test]
    fn parses_sway_tree_for_active_running_and_fullscreen() {
        let tree = r#"{
            "type": "root",
            "focused": false,
            "nodes": [
                {
                    "type": "workspace",
                    "focused": false,
                    "visible": true,
                    "fullscreen_mode": 1,
                    "nodes": [
                        { "type": "con", "focused": true, "visible": true, "fullscreen_mode": 1, "pid": 123, "app_id": "mpv" },
                        { "type": "con", "focused": false, "visible": true, "fullscreen_mode": 0, "pid": 999, "app_id": "com.crosspaste.desktop" }
                    ],
                    "floating_nodes": [
                        { "type": "floating_con", "focused": false, "visible": true, "fullscreen_mode": 0, "pid": 456, "app_id": null, "window_properties": { "class": "Code" } }
                    ]
                }
            ]
        }"#;
        assert_eq!(parse_sway_focused_app_name(tree).as_deref(), Some("mpv"));
        assert_eq!(
            parse_sway_running_app_names(tree, 999, "com.crosspaste.desktop"),
            vec!["Code".to_owned(), "mpv".to_owned()]
        );
        assert_eq!(
            parse_sway_fullscreen_active(tree, 999, "com.crosspaste.desktop"),
            Some(true)
        );

        // Empty Sway workspace carries `fullscreen_mode: 1` by spec -> must NOT report fullscreen.
        let empty_ws = r#"{
            "type": "root",
            "focused": false,
            "nodes": [
                {
                    "type": "output",
                    "focused": false,
                    "nodes": [
                        { "type": "workspace", "focused": true, "visible": true, "fullscreen_mode": 1, "nodes": [] }
                    ]
                }
            ]
        }"#;
        assert_eq!(
            parse_sway_fullscreen_active(empty_ws, 999, "com.crosspaste.desktop"),
            Some(false)
        );

        // Fullscreen parent container with non-fullscreen focused child window -> MUST report fullscreen.
        let fs_parent_con = r#"{
            "type": "root",
            "focused": false,
            "nodes": [
                {
                    "type": "workspace",
                    "focused": false,
                    "visible": true,
                    "fullscreen_mode": 1,
                    "nodes": [
                        {
                            "type": "con",
                            "focused": false,
                            "visible": true,
                            "fullscreen_mode": 1,
                            "nodes": [
                                { "type": "con", "focused": true, "visible": true, "fullscreen_mode": 0, "pid": 777, "app_id": "firefox" }
                            ]
                        }
                    ]
                }
            ]
        }"#;
        assert_eq!(
            parse_sway_fullscreen_active(fs_parent_con, 999, "com.crosspaste.desktop"),
            Some(true)
        );

        // Background workspace fullscreen (`visible: false`) does not suppress when normal window focused.
        let bg_fs = r#"{
            "type": "root",
            "focused": false,
            "nodes": [
                {
                    "type": "workspace",
                    "focused": false,
                    "visible": false,
                    "fullscreen_mode": 1,
                    "nodes": [
                        { "type": "con", "focused": false, "visible": false, "fullscreen_mode": 1, "pid": 123, "app_id": "mpv" }
                    ]
                },
                {
                    "type": "workspace",
                    "focused": false,
                    "visible": true,
                    "fullscreen_mode": 1,
                    "nodes": [
                        { "type": "con", "focused": true, "visible": true, "fullscreen_mode": 0, "pid": 456, "app_id": "Alacritty" }
                    ]
                }
            ]
        }"#;
        assert_eq!(
            parse_sway_fullscreen_active(bg_fs, 999, "com.crosspaste.desktop"),
            Some(false)
        );
    }

    #[test]
    fn parses_niri_focused_window_and_windows_list() {
        let focused = r#"{"Ok":{"FocusedWindow":{"id":7,"app_id":"org.gnome.Nautilus","pid":321,"is_focused":true}}}"#;
        assert_eq!(
            parse_niri_focused_window_app_id(focused).as_deref(),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(
            parse_niri_focused_window_app_id(r#"{"Ok":{"FocusedWindow":null}}"#),
            None
        );

        let windows = r#"{"Ok":{"Windows":[
            {"id":1,"app_id":"firefox","pid":10},
            {"id":2,"app_id":"com.crosspaste.desktop","pid":20},
            {"id":3,"app_id":"Alacritty","pid":999},
            {"id":4,"app_id":"org.keepassxc.KeePassXC","pid":30}
        ]}}"#;
        assert_eq!(
            parse_niri_running_app_ids(windows, 999, "com.crosspaste.desktop"),
            vec!["firefox".to_owned(), "org.keepassxc.KeePassXC".to_owned()]
        );
    }

    #[test]
    fn parses_x11_wm_class() {
        assert_eq!(
            parse_wm_class(b"navigator\0Firefox\0").as_deref(),
            Some("Firefox")
        );
        assert_eq!(parse_wm_class(b"xterm\0\0").as_deref(), Some("xterm"));
        assert_eq!(parse_wm_class(b""), None);
    }

    #[test]
    fn queries_niri_and_hyprland_over_real_unix_sockets() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let niri_sock = dir.path().join("niri.sock");
        let listener = UnixListener::bind(&niri_sock).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req = String::new();
                reader.read_line(&mut req).unwrap();
                let resp = match req.trim() {
                    "\"FocusedWindow\"" => {
                        "{\"Ok\":{\"FocusedWindow\":{\"id\":1,\"app_id\":\"firefox\",\"pid\":10}}}\n"
                    }
                    "\"Windows\"" => {
                        "{\"Ok\":{\"Windows\":[{\"id\":1,\"app_id\":\"firefox\",\"pid\":10},{\"id\":2,\"app_id\":\"com.crosspaste.desktop\",\"pid\":999}]}}\n"
                    }
                    other => panic!("unexpected Niri IPC request: {other}"),
                };
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let resolver = ActiveAppResolver::Niri {
            socket_path: niri_sock,
            toplevel: None,
        };
        assert_eq!(
            resolver.get_active_app().map(|a| a.app_name).as_deref(),
            Some("firefox")
        );
        assert_eq!(
            resolver.list_running_apps(999, "com.crosspaste.desktop"),
            vec!["firefox".to_owned()]
        );
        server.join().unwrap();

        // Hyprland transient IPC failures return `TransientError` and recover cleanly once IPC responds.
        let hypr_sock = dir.path().join("hypr.sock");
        let hypr_listener = UnixListener::bind(&hypr_sock).unwrap();
        let hypr_server = std::thread::spawn(move || {
            for attempt in 0..4 {
                let (mut stream, _) = hypr_listener.accept().unwrap();
                let mut req = [0u8; 32];
                let _ = stream.read(&mut req);
                if attempt < 3 {
                    // Simulate invalid/aborted IPC reply.
                    let _ = stream.write_all(b"invalid");
                } else {
                    let _ = stream.write_all(br#"{"class":"mpv","pid":42,"fullscreen":2}"#);
                }
            }
        });

        let hypr = ActiveAppResolver::Hyprland {
            socket_path: hypr_sock,
        };
        for _ in 0..3 {
            assert_eq!(
                hypr.wayland_fullscreen_state(999, "com.crosspaste.desktop"),
                FullscreenState::TransientError
            );
        }
        assert_eq!(
            hypr.wayland_fullscreen_state(999, "com.crosspaste.desktop"),
            FullscreenState::Active
        );
        hypr_server.join().unwrap();
    }
}
