//! NDJSON control protocol exchanged over `stdin`/`stdout` between CrossPaste and a running
//! `runtime: "service"` plugin process.

use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

pub const SERVICE_PROTOCOL_VERSION: u32 = 1;
pub const MAX_CONTROL_LINE_BYTES: usize = 64 * 1024;

/// Local control-plane connection details delivered inside [`HostToPluginMessage::Bootstrap`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginApiBootstrap {
    pub endpoint: String,
    pub token: String,
}

impl fmt::Debug for PluginApiBootstrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginApiBootstrap")
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// Why the host is asking a service plugin to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShutdownReason {
    Disabled,
    Reload,
    AppExit,
}

/// Messages written by CrossPaste as single-line JSON onto the plugin's `stdin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostToPluginMessage {
    Bootstrap {
        protocol_version: u32,
        plugin_id: String,
        plugin_version: String,
        run_id: String,
        api: PluginApiBootstrap,
        data_dir: String,
        language: String,
        capabilities: Vec<String>,
    },
    LocaleChanged {
        language: String,
    },
    AccountChanged {
        signed_in: bool,
    },
    OpenSettings,
    Shutdown {
        reason: ShutdownReason,
    },
}

/// Runtime health states reported by a service plugin via [`PluginToHostMessage::Status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReportedServiceState {
    Running,
    Degraded,
    PermissionRequired,
}

/// Notification severity reported by a service plugin via [`PluginToHostMessage::Notify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginNotifyLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Messages written by the plugin as single-line JSON onto its `stdout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PluginToHostMessage {
    Ready {
        #[serde(default)]
        has_settings_ui: bool,
        #[serde(default)]
        summary: Option<String>,
    },
    Status {
        state: ReportedServiceState,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        permission_hint: Option<String>,
    },
    Notify {
        level: PluginNotifyLevel,
        title: String,
        #[serde(default)]
        message: Option<String>,
    },
    Heartbeat,
}

/// Outcome of reading a single bounded newline-delimited frame from an untrusted child pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedLine {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

/// Reads one line terminated by `\n` (or EOF), keeping at most `max_bytes`. If a line exceeds
/// `max_bytes`, drains the remainder up to `\n` so subsequent lines remain aligned without
/// growing memory unboundedly.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(BoundedLine::Eof);
            }
            break;
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            if !too_long {
                let slice = &chunk[..pos];
                if buf.len().saturating_add(slice.len()) > max_bytes {
                    too_long = true;
                } else {
                    buf.extend_from_slice(slice);
                }
            }
            reader.consume(pos + 1);
            break;
        }
        let len = chunk.len();
        if !too_long {
            if buf.len().saturating_add(len) > max_bytes {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(chunk);
            }
        }
        reader.consume(len);
    }

    if too_long {
        return Ok(BoundedLine::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(BoundedLine::Line(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[test]
    fn bootstrap_message_serializes_expected_wire_shape_and_redacts_token_debug() {
        let msg = HostToPluginMessage::Bootstrap {
            protocol_version: SERVICE_PROTOCOL_VERSION,
            plugin_id: "com.crosspaste.mouse".to_owned(),
            plugin_version: "1.0.0".to_owned(),
            run_id: "run-1".to_owned(),
            api: PluginApiBootstrap {
                endpoint: "/tmp/cli.sock".to_owned(),
                token: "super-secret-token".to_owned(),
            },
            data_dir: "/tmp/data".to_owned(),
            language: "zh".to_owned(),
            capabilities: vec!["devices.read".to_owned()],
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"bootstrap\""), "{json}");
        assert!(json.contains("\"protocolVersion\":1"), "{json}");
        assert!(
            json.contains("\"pluginId\":\"com.crosspaste.mouse\""),
            "{json}"
        );
        assert!(json.contains("\"dataDir\":\"/tmp/data\""), "{json}");
        assert!(!format!("{msg:?}").contains("super-secret-token"));

        let signed_in_json =
            serde_json::to_string(&HostToPluginMessage::AccountChanged { signed_in: true })
                .unwrap();
        assert_eq!(
            signed_in_json,
            r#"{"type":"accountChanged","signedIn":true}"#
        );
        let signed_out_json =
            serde_json::to_string(&HostToPluginMessage::AccountChanged { signed_in: false })
                .unwrap();
        assert_eq!(
            signed_out_json,
            r#"{"type":"accountChanged","signedIn":false}"#
        );

        let ready: PluginToHostMessage =
            serde_json::from_str(r#"{"type":"ready","hasSettingsUi":true,"summary":"ok"}"#)
                .unwrap();
        assert_eq!(
            ready,
            PluginToHostMessage::Ready {
                has_settings_ui: true,
                summary: Some("ok".to_owned()),
            }
        );

        let status: PluginToHostMessage = serde_json::from_str(
            r#"{"type":"status","state":"permissionRequired","message":"grant","permissionHint":"macos_accessibility"}"#,
        )
        .unwrap();
        assert_eq!(
            status,
            PluginToHostMessage::Status {
                state: ReportedServiceState::PermissionRequired,
                message: Some("grant".to_owned()),
                permission_hint: Some("macos_accessibility".to_owned()),
            }
        );
    }

    #[tokio::test]
    async fn read_bounded_line_rejects_oversized_line_and_recovers_alignment() {
        let input = b"first\n0123456789abcdef\nsecond\r\n";
        let mut reader = BufReader::new(&input[..]);
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            BoundedLine::Line(b"first".to_vec())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            BoundedLine::TooLong
        );
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            BoundedLine::Line(b"second".to_vec())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            BoundedLine::Eof
        );
    }
}
