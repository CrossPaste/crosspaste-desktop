//! Built-in CrossPaste MCP Server (1:1 port of Kotlin `DesktopMcpServer.kt`).
//!
//! Serves Streamable HTTP at `http://127.0.0.1:<port>/mcp` alongside the legacy SSE transport
//! at `http://127.0.0.1:<port>/` so existing clients configured for Kotlin CrossPaste migrate
//! transparently without changing their configuration.

pub mod bridge;
pub mod formatter;
pub mod protocol;
pub mod resources;
pub mod tools;
pub(crate) mod transport;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::task::JoinHandle;

pub use self::bridge::{McpAppBridge, McpServerDeps, McpSyncFuture};
use self::formatter::McpPasteItemFormatter;
use self::protocol::McpDispatcher;
use self::resources::McpResourceProvider;
use self::tools::McpToolProvider;
use self::transport::{TransportState, mcp_router};

/// Default MCP server port (Kotlin `DesktopMcpServer.DEFAULT_PORT`).
pub const DEFAULT_PORT: u16 = 13130;
/// Streamable HTTP endpoint path (Kotlin `DesktopMcpServer.HTTP_PATH`).
pub const HTTP_PATH: &str = "/mcp";

const STOP_TIMEOUT: Duration = Duration::from_secs(2);

struct RunningInstance {
    port: u16,
    shutdown_http: oneshot::Sender<()>,
    transport_state: TransportState,
    task: JoinHandle<()>,
}

struct LifecycleState {
    configured_port: i32,
    running: Option<RunningInstance>,
}

/// Long-lived local MCP server with atomic start/stop/restart semantics matching Kotlin
/// `DesktopMcpServer.kt`: a port change binds the replacement listener BEFORE stopping the
/// existing server, keeping the working endpoint alive if binding fails.
pub struct DesktopMcpServer {
    dispatcher: Arc<McpDispatcher>,
    lifecycle: AsyncMutex<LifecycleState>,
    actual_port: AtomicU16,
}

impl DesktopMcpServer {
    pub fn new(configured_port: i32, deps: McpServerDeps) -> Self {
        let formatter = Arc::new(McpPasteItemFormatter::new(
            deps.paste_dao.clone(),
            deps.path_provider.clone(),
            deps.image_writer,
        ));
        let tool_provider = Arc::new(McpToolProvider::new(
            deps.app_info,
            deps.paste_dao.clone(),
            deps.paste_tag_dao,
            deps.sync_runtime_info_dao,
            deps.path_provider,
            formatter.clone(),
            deps.app_bridge,
        ));
        let resource_provider = Arc::new(McpResourceProvider::new(deps.paste_dao, formatter));
        let dispatcher = Arc::new(McpDispatcher::new(tool_provider, resource_provider));
        Self {
            dispatcher,
            lifecycle: AsyncMutex::new(LifecycleState {
                configured_port,
                running: None,
            }),
            actual_port: AtomicU16::new(0),
        }
    }

    /// Resolves `port` (`<= 0` falls back to [`DEFAULT_PORT`]).
    pub fn resolve_port(port: i32) -> io::Result<u16> {
        let resolved = if port > 0 {
            port
        } else {
            i32::from(DEFAULT_PORT)
        };
        u16::try_from(resolved)
            .ok()
            .filter(|&p| p >= 1)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Invalid MCP server port: {port}"),
                )
            })
    }

    /// Effective listening port, or `0` when stopped.
    pub fn port(&self) -> u16 {
        self.actual_port.load(Ordering::Acquire)
    }

    pub fn is_running(&self) -> bool {
        self.port() != 0
    }

    /// Starts the MCP server on its configured port (idempotent if already running).
    pub async fn start(&self) -> io::Result<u16> {
        let mut state = self.lifecycle.lock().await;
        if let Some(running) = &state.running {
            return Ok(running.port);
        }
        let port = Self::resolve_port(state.configured_port)?;
        let instance = self.spawn_instance(port).await?;
        let bound_port = instance.port;
        state.running = Some(instance);
        self.actual_port.store(bound_port, Ordering::Release);
        tracing::info!("MCP Server started at 127.0.0.1:{bound_port} (Streamable HTTP + SSE)");
        Ok(bound_port)
    }

    /// Stops the MCP server if running.
    pub async fn stop(&self) {
        let mut state = self.lifecycle.lock().await;
        if let Some(instance) = state.running.take() {
            self.actual_port.store(0, Ordering::Release);
            stop_instance(instance).await;
            tracing::info!("MCP Server stopped");
        }
    }

    /// Starts or restarts the MCP server on `new_port` (`0` = [`DEFAULT_PORT`]).
    /// Binds the replacement before stopping the previous instance so a bind failure leaves
    /// any currently running server untouched.
    pub async fn restart(&self, new_port: i32) -> io::Result<u16> {
        let mut state = self.lifecycle.lock().await;
        let port = Self::resolve_port(new_port)?;
        if let Some(current) = &state.running
            && current.port == port
        {
            state.configured_port = new_port;
            return Ok(port);
        }

        let replacement = self.spawn_instance(port).await?;
        let bound_port = replacement.port;
        let previous = state.running.replace(replacement);
        state.configured_port = new_port;
        self.actual_port.store(bound_port, Ordering::Release);

        if let Some(prev) = previous {
            stop_instance(prev).await;
        }
        tracing::info!("MCP Server restarted at 127.0.0.1:{bound_port} (Streamable HTTP + SSE)");
        Ok(bound_port)
    }

    async fn spawn_instance(&self, port: u16) -> io::Result<RunningInstance> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let listener = TcpListener::bind(addr).await?;
        let bound_port = listener.local_addr()?.port();
        let (shutdown_http, shutdown_http_rx) = oneshot::channel::<()>();
        let transport_state = TransportState::new(self.dispatcher.clone());
        let router = mcp_router(transport_state.clone());
        let task = tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown_http_rx.await;
            });
            if let Err(error) = server.await {
                tracing::warn!(%error, "MCP HTTP server exited with error");
            }
        });
        Ok(RunningInstance {
            port: bound_port,
            shutdown_http,
            transport_state,
            task,
        })
    }
}

async fn stop_instance(instance: RunningInstance) {
    instance.transport_state.close_all_streams();
    let _ = instance.shutdown_http.send(());
    let mut task = instance.task;
    if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{
        PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
    use crosspaste_storage::{DB_NAME, Database};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    use super::*;
    use crosspaste_platform::image::system_image_writer;

    struct TestFixture {
        _dir: tempfile::TempDir,
        data_dir: PathBuf,
        paste_dao: Arc<SqlPasteDao>,
        tag_dao: Arc<SqlPasteTagDao>,
        sync_dao: Arc<SqlSyncRuntimeInfoDao>,
        server: DesktopMcpServer,
    }

    impl TestFixture {
        fn new() -> Self {
            Self::with_bridge(None)
        }

        fn with_bridge(app_bridge: Option<Arc<dyn McpAppBridge>>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().to_path_buf();
            let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
            let app_info = AppInfo {
                app_instance_id: "mcp-test-instance".into(),
                app_version: "3.0.0".into(),
                app_revision: "test".into(),
                user_name: "tester".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            };
            let path_provider = Arc::new(UserDataPathProvider::new(data_dir.clone()));
            let paste_dao = Arc::new(SqlPasteDao::new(
                app_info.clone(),
                db.clone(),
                path_provider.clone(),
            ));
            let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
            let sync_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
            let server = DesktopMcpServer::new(
                0,
                McpServerDeps {
                    app_info,
                    paste_dao: paste_dao.clone(),
                    paste_tag_dao: tag_dao.clone(),
                    sync_runtime_info_dao: sync_dao.clone(),
                    path_provider,
                    image_writer: system_image_writer(),
                    app_bridge,
                },
            );
            Self {
                _dir: dir,
                data_dir,
                paste_dao,
                tag_dao,
                sync_dao,
                server,
            }
        }
    }

    async fn free_port() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    }

    async fn mcp_post(
        client: &reqwest::Client,
        url: &str,
        session_id: Option<&str>,
        body: Value,
    ) -> reqwest::Response {
        let mut req = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        req.send().await.unwrap()
    }

    #[tokio::test]
    async fn streamable_http_full_mcp_flow_and_dns_rebinding_protection() {
        let fx = TestFixture::new();
        let port = free_port().await;
        assert_eq!(fx.server.restart(i32::from(port)).await.unwrap(), port);
        assert!(fx.server.is_running());

        let base = format!("http://127.0.0.1:{port}");
        let mcp_url = format!("{base}/mcp");
        let client = reqwest::Client::new();

        // 1. Cross-origin request is rejected with 403 Forbidden (DNS rebinding guard).
        let rejected = client
            .post(&mcp_url)
            .header("Origin", "https://example.com")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), reqwest::StatusCode::FORBIDDEN);

        // 2. Legacy POST with expired session returns 404 "Session not found" (Kotlin parity).
        let legacy_missing = client
            .post(format!("{base}/?sessionId=expired"))
            .send()
            .await
            .unwrap();
        assert_eq!(legacy_missing.status(), reqwest::StatusCode::NOT_FOUND);
        assert_eq!(legacy_missing.text().await.unwrap(), "Session not found");

        // 3. Streamable HTTP initialize returns Mcp-Session-Id and serverInfo.
        let init_resp = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1.0.0"}
                }
            }),
        )
        .await;
        assert_eq!(init_resp.status(), reqwest::StatusCode::OK);
        let session_id = init_resp
            .headers()
            .get("Mcp-Session-Id")
            .expect("Mcp-Session-Id header")
            .to_str()
            .unwrap()
            .to_owned();
        let init_json: Value = init_resp.json().await.unwrap();
        assert_eq!(
            init_json["result"]["serverInfo"]["name"],
            "crosspaste-mcp-server"
        );
        assert_eq!(init_json["result"]["protocolVersion"], "2025-11-25");

        // 4. notifications/initialized returns 202 Accepted.
        let notif_resp = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
        )
        .await;
        assert_eq!(notif_resp.status(), reqwest::StatusCode::ACCEPTED);

        // 5. tools/list returns all 11 tools.
        let tools_json: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await
        .json()
        .await
        .unwrap();
        let tool_names: Vec<&str> = tools_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            tool_names,
            vec![
                "search_clipboard",
                "get_paste_item",
                "get_clipboard_stats",
                "list_tags",
                "add_to_clipboard",
                "edit_paste_item",
                "delete_paste_item",
                "add_tag_to_paste",
                "remove_tag_from_paste",
                "list_devices",
                "sync_paste_to_device",
            ]
        );

        // 6. add_to_clipboard + search_clipboard + get_paste_item + resources/read
        let add_json: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": "hello from mcp", "type": "text"}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        let add_text = add_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(add_text.contains("Successfully added to clipboard with ID:"));
        assert!(add_text.contains("(type: text)"));

        // Add color item and verify Hex + RGBA formatting.
        let color_add: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": "#FF8000", "type": "color"}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(color_add["result"]["isError"].is_null());

        let latest_item: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "get_paste_item", "arguments": {}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        let latest_text = latest_item["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(latest_text.contains("Type: color"), "{latest_text}");
        assert!(latest_text.contains("Hex: #FF8000FF"), "{latest_text}");
        assert!(
            latest_text.contains("RGBA: rgba(255, 128, 0, 1.0)"),
            "{latest_text}"
        );

        // Search with tag + unknown type errors.
        let tag_id = fx.tag_dao.create_paste_tag("Favorite", 0xFF0000).unwrap();
        assert!(tag_id > 0);
        let tags_json: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {"name": "list_tags", "arguments": {}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(
            tags_json["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Favorite")
        );

        let bad_type: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {"name": "search_clipboard", "arguments": {"type": "bogus"}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert_eq!(bad_type["result"]["isError"], true);

        // Read clipboard://stats resource.
        let stats_res: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "resources/read",
                "params": {"uri": "clipboard://stats"}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        let stats_json: Value =
            serde_json::from_str(stats_res["result"]["contents"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(stats_json["totalCount"], 2);
        assert_eq!(stats_json["types"]["text"]["count"], 1);
        assert_eq!(stats_json["types"]["color"]["count"], 1);

        // Image paste returns inline ImageContent when platform image encoder is available.
        let img_path = fx.data_dir.join("sample.png");
        let writer = system_image_writer();
        let rgba = crosspaste_platform::image::RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
        };
        if let Some(png) = writer.encode_rgba_png(&rgba) {
            std::fs::write(&img_path, png).unwrap();
            let add_img: Value = mcp_post(
                &client,
                &mcp_url,
                Some(&session_id),
                json!({
                    "jsonrpc": "2.0",
                    "id": 9,
                    "method": "tools/call",
                    "params": {
                        "name": "add_to_clipboard",
                        "arguments": {
                            "content": img_path.to_string_lossy(),
                            "type": "image"
                        }
                    }
                }),
            )
            .await
            .json()
            .await
            .unwrap();
            assert!(add_img["result"]["isError"].is_null(), "{add_img}");

            let img_item: Value = mcp_post(
                &client,
                &mcp_url,
                Some(&session_id),
                json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "tools/call",
                    "params": {"name": "get_paste_item", "arguments": {}}
                }),
            )
            .await
            .json()
            .await
            .unwrap();
            let blocks = img_item["result"]["content"].as_array().unwrap();
            assert_eq!(blocks.len(), 2, "{img_item}");
            assert_eq!(blocks[1]["type"], "image");
            assert_eq!(blocks[1]["mimeType"], "image/png");
            assert!(!blocks[1]["data"].as_str().unwrap().is_empty());
        }

        // LOADING row reports retryable error on get_paste_item.
        let loading_id = fx
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "mcp-test-instance".into(),
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        vec!["text/plain".into()],
                        "pending".into(),
                        None,
                    ))),
                    paste_collection: PasteCollection::default(),
                    paste_type: PasteType::TEXT.code,
                    source: Some("Test".into()),
                    size: 7,
                    hash: "h".into(),
                    paste_state: paste_state::LOADING,
                    ..PasteData::default()
                },
                Some(paste_state::LOADING),
            )
            .unwrap();
        let loading_resp: Value = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {"name": "get_paste_item", "arguments": {"id": loading_id}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert_eq!(loading_resp["result"]["isError"], true);
        assert!(
            loading_resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("still being saved")
        );

        fx.server.stop().await;
        assert!(!fx.server.is_running());
    }

    #[tokio::test]
    async fn restart_keeps_existing_server_alive_when_target_port_is_busy() {
        let fx = TestFixture::new();
        let port1 = free_port().await;
        assert_eq!(fx.server.restart(i32::from(port1)).await.unwrap(), port1);

        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        assert!(fx.server.restart(i32::from(busy_port)).await.is_err());

        // Original port remains bound and serving.
        assert_eq!(fx.server.port(), port1);
        let client = reqwest::Client::new();
        let resp = mcp_post(
            &client,
            &format!("http://127.0.0.1:{port1}/mcp"),
            None,
            json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
        )
        .await;
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        drop(occupied);
        fx.server.stop().await;
    }

    #[tokio::test]
    async fn legacy_sse_transport_exchanges_jsonrpc_messages() {
        let fx = TestFixture::new();
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        let base = format!("http://127.0.0.1:{port}");
        let client = reqwest::Client::new();
        let mut sse = client
            .get(format!("{base}/"))
            .header("Accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(sse.status(), reqwest::StatusCode::OK);

        // First chunk contains the `event: endpoint` line with `/?sessionId=...`.
        let first_chunk = sse.chunk().await.unwrap().expect("endpoint chunk");
        let first_text = String::from_utf8(first_chunk.to_vec()).unwrap();
        let endpoint = first_text
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .expect("endpoint data line")
            .to_owned();
        assert!(endpoint.starts_with("/?sessionId="), "{endpoint}");

        // POST JSON-RPC ping to that endpoint -> 202 Accepted, response arrives on SSE stream.
        let post_resp = client
            .post(format!("{base}{endpoint}"))
            .json(&json!({"jsonrpc": "2.0", "id": 42, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(post_resp.status(), reqwest::StatusCode::ACCEPTED);

        let second_chunk = sse.chunk().await.unwrap().expect("message chunk");
        let second_text = String::from_utf8(second_chunk.to_vec()).unwrap();
        assert!(second_text.contains("event: message"), "{second_text}");
        let data_line = second_text
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .expect("message data line");
        let msg: Value = serde_json::from_str(data_line).unwrap();
        assert_eq!(msg["id"], 42);
        assert_eq!(msg["result"], json!({}));

        fx.server.stop().await;
    }

    #[tokio::test]
    async fn mcp_created_items_are_excluded_from_outbound_device_pull() {
        let fx = TestFixture::new();
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        // Insert a regular local clipboard item first.
        let normal_id = fx
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "mcp-test-instance".into(),
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        vec!["text/plain".into()],
                        "regular clipboard text".into(),
                        None,
                    ))),
                    paste_collection: PasteCollection::default(),
                    paste_type: PasteType::TEXT.code,
                    source: Some("Notes".into()),
                    size: 22,
                    hash: "regular-hash".into(),
                    paste_state: paste_state::LOADED,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();

        // Add a text item and a file item via MCP `add_to_clipboard`.
        let client = reqwest::Client::new();
        let mcp_url = format!("http://127.0.0.1:{port}/mcp");
        let add_text = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": "local-only mcp secret", "type": "text"}
                }
            }),
        )
        .await;
        assert_eq!(add_text.status(), reqwest::StatusCode::OK);

        // Both recent pull queries must return only the regular item, excluding the MCP item.
        let recent = fx.paste_dao.get_recent_paste_data(None, 10).unwrap();
        assert_eq!(
            recent.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![normal_id]
        );
        let after_zero = fx.paste_dao.get_recent_paste_data_after_id(0, 10).unwrap();
        assert_eq!(
            after_zero.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![normal_id]
        );
        let after_normal = fx
            .paste_dao
            .get_recent_paste_data_after_id(normal_id, 10)
            .unwrap();
        assert!(after_normal.is_empty());

        // Local search still sees both items.
        let local_all = fx
            .paste_dao
            .search_paste_data(&crosspaste_storage::paste::PasteSearch::new(Vec::new(), 10))
            .unwrap();
        assert_eq!(local_all.len(), 2);

        fx.server.stop().await;
    }

    #[tokio::test]
    async fn delete_mcp_session_closes_associated_get_sse_stream_immediately() {
        let fx = TestFixture::new();
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        let mcp_url = format!("http://127.0.0.1:{port}/mcp");
        let client = reqwest::Client::new();

        let init_resp = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1.0.0"}
                }
            }),
        )
        .await;
        let session_id = init_resp
            .headers()
            .get("Mcp-Session-Id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();

        let mut get_stream = client
            .get(&mcp_url)
            .header("Accept", "text/event-stream")
            .header("Mcp-Session-Id", &session_id)
            .send()
            .await
            .unwrap();
        assert_eq!(get_stream.status(), reqwest::StatusCode::OK);

        let delete_resp = client
            .delete(&mcp_url)
            .header("Mcp-Session-Id", &session_id)
            .send()
            .await
            .unwrap();
        assert_eq!(delete_resp.status(), reqwest::StatusCode::NO_CONTENT);

        // The open GET SSE stream must terminate with EOF promptly after DELETE.
        let next = tokio::time::timeout(Duration::from_secs(1), get_stream.chunk())
            .await
            .expect("GET SSE stream did not close after DELETE")
            .unwrap();
        assert!(next.is_none());

        // Subsequent requests with the deleted session ID get 404.
        let after_delete = mcp_post(
            &client,
            &mcp_url,
            Some(&session_id),
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        )
        .await;
        assert_eq!(after_delete.status(), reqwest::StatusCode::NOT_FOUND);

        fx.server.stop().await;
    }

    #[tokio::test]
    async fn accepts_3_mib_payload_on_both_transports_and_rejects_above_4_mib() {
        let fx = TestFixture::new();
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        let base = format!("http://127.0.0.1:{port}");
        let mcp_url = format!("{base}/mcp");
        let client = reqwest::Client::new();
        let three_mib_text = "a".repeat(3 * 1024 * 1024);

        // 1. Streamable HTTP accepts 3 MiB payload (exceeds Axum's 2 MiB default, within Kotlin's 4 MiB limit).
        let streamable_resp = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": three_mib_text, "type": "text"}
                }
            }),
        )
        .await;
        assert_eq!(streamable_resp.status(), reqwest::StatusCode::OK);
        let streamable_json: Value = streamable_resp.json().await.unwrap();
        assert!(streamable_json["result"]["isError"].is_null());

        // 2. Legacy SSE POST accepts 3 MiB payload as well.
        let mut sse = client
            .get(format!("{base}/"))
            .header("Accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        let endpoint_chunk = sse.chunk().await.unwrap().unwrap();
        let endpoint = String::from_utf8(endpoint_chunk.to_vec())
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap()
            .to_owned();
        let legacy_resp = client
            .post(format!("{base}{endpoint}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": "b".repeat(3 * 1024 * 1024), "type": "text"}
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(legacy_resp.status(), reqwest::StatusCode::ACCEPTED);

        // 3. Payloads over 4 MiB are rejected with 413 Payload Too Large.
        let oversized = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": "c".repeat(4 * 1024 * 1024 + 1024), "type": "text"}
                }
            }),
        )
        .await;
        assert_eq!(oversized.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

        fx.server.stop().await;
    }

    #[tokio::test]
    async fn idle_and_capped_sessions_evict_and_close_streams() {
        let fx = TestFixture::new();
        let state =
            TransportState::with_limits(fx.server.dispatcher.clone(), Duration::from_millis(50), 2);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = mcp_router(state.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let mcp_url = format!("http://127.0.0.1:{port}/mcp");
        let client = reqwest::Client::new();
        let init = |id: i64| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1.0.0"}
                }
            })
        };

        // Open session 1 + SSE stream, then open sessions 2 and 3 (cap = 2 -> session 1 evicted).
        let s1 = mcp_post(&client, &mcp_url, None, init(1))
            .await
            .headers()
            .get("Mcp-Session-Id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let mut s1_stream = client
            .get(&mcp_url)
            .header("Accept", "text/event-stream")
            .header("Mcp-Session-Id", &s1)
            .send()
            .await
            .unwrap();
        assert_eq!(s1_stream.status(), reqwest::StatusCode::OK);

        let _s2 = mcp_post(&client, &mcp_url, None, init(2)).await;
        let s3 = mcp_post(&client, &mcp_url, None, init(3))
            .await
            .headers()
            .get("Mcp-Session-Id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();

        // Session 1's SSE stream must close immediately upon cap eviction.
        let evicted = tokio::time::timeout(Duration::from_secs(1), s1_stream.chunk())
            .await
            .expect("evicted session stream did not close")
            .unwrap();
        assert!(evicted.is_none());

        // Session 3 opens a GET SSE stream and then goes completely idle (> 50ms) with NO
        // subsequent HTTP requests: the background reaper must proactively evict it and close
        // the open SSE stream with EOF.
        let mut s3_stream = client
            .get(&mcp_url)
            .header("Accept", "text/event-stream")
            .header("Mcp-Session-Id", &s3)
            .send()
            .await
            .unwrap();
        assert_eq!(s3_stream.status(), reqwest::StatusCode::OK);

        let idle_eof = tokio::time::timeout(Duration::from_secs(1), s3_stream.chunk())
            .await
            .expect("idle session SSE stream did not close without subsequent HTTP requests")
            .unwrap();
        assert!(idle_eof.is_none());

        // Subsequent POST with the reaped session ID gets 404.
        let expired = mcp_post(
            &client,
            &mcp_url,
            Some(&s3),
            json!({"jsonrpc": "2.0", "id": 4, "method": "ping"}),
        )
        .await;
        assert_eq!(expired.status(), reqwest::StatusCode::NOT_FOUND);

        state.close_all_streams();
        task.abort();
    }

    #[tokio::test]
    async fn transport_security_boundaries_and_jsonrpc_edge_cases() {
        let fx = TestFixture::new();
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        let base = format!("http://127.0.0.1:{port}");
        let mcp_url = format!("{base}/mcp");
        let client = reqwest::Client::new();

        // 1. Duplicate Origin header smuggling (first valid loopback, second evil) -> 403.
        let mut smuggled_headers = reqwest::header::HeaderMap::new();
        smuggled_headers.append(
            reqwest::header::ORIGIN,
            reqwest::header::HeaderValue::from_static("http://localhost:13130"),
        );
        smuggled_headers.append(
            reqwest::header::ORIGIN,
            reqwest::header::HeaderValue::from_static("https://evil.example"),
        );
        let smuggled = client
            .post(&mcp_url)
            .headers(smuggled_headers)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(smuggled.status(), reqwest::StatusCode::FORBIDDEN);

        // 2. Origin with path or null -> 403.
        for bad_origin in ["null", "http://127.0.0.1:13130/evil", "file:///etc/passwd"] {
            let resp = client
                .post(&mcp_url)
                .header("Origin", bad_origin)
                .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
                .send()
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                reqwest::StatusCode::FORBIDDEN,
                "origin {bad_origin} must be rejected"
            );
        }

        // 3. Non-loopback Host header (DNS rebinding) -> 403.
        let bad_host = client
            .post(&mcp_url)
            .header("Host", "rebind.attacker.example:13130")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_host.status(), reqwest::StatusCode::FORBIDDEN);

        // 4. Malformed JSON -> 400 + JSON-RPC ERR_PARSE (-32700).
        let parse_err = client
            .post(&mcp_url)
            .header("Content-Type", "application/json")
            .body("{broken json")
            .send()
            .await
            .unwrap();
        assert_eq!(parse_err.status(), reqwest::StatusCode::BAD_REQUEST);
        let parse_json: Value = parse_err.json().await.unwrap();
        assert_eq!(parse_json["error"]["code"], protocol::ERR_PARSE);

        // 5. Empty batch [] and primitive payload -> 400 + ERR_INVALID_REQUEST (-32600).
        for raw in ["[]", "42"] {
            let resp = client
                .post(&mcp_url)
                .header("Content-Type", "application/json")
                .body(raw)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);
            let body: Value = resp.json().await.unwrap();
            assert_eq!(body["error"]["code"], protocol::ERR_INVALID_REQUEST);
        }

        // 6. Malformed initialize (wrong jsonrpc version) must NOT mint a session ID.
        let bad_init = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({"jsonrpc": "1.0", "id": 1, "method": "initialize"}),
        )
        .await;
        assert_eq!(bad_init.status(), reqwest::StatusCode::OK);
        assert!(bad_init.headers().get("Mcp-Session-Id").is_none());
        let bad_init_json: Value = bad_init.json().await.unwrap();
        assert_eq!(
            bad_init_json["error"]["code"],
            protocol::ERR_INVALID_REQUEST
        );

        // 7. JSON-RPC batch with mixed requests and notifications returns array of responses.
        let batch_resp = mcp_post(
            &client,
            &mcp_url,
            None,
            json!([
                {"jsonrpc": "2.0", "id": 10, "method": "ping"},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 11, "method": "prompts/list"}
            ]),
        )
        .await;
        assert_eq!(batch_resp.status(), reqwest::StatusCode::OK);
        let batch_json: Value = batch_resp.json().await.unwrap();
        let arr = batch_json.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], 10);
        assert_eq!(arr[1]["id"], 11);

        // 8. Notification-only batch returns 202 Accepted.
        let notif_batch = mcp_post(
            &client,
            &mcp_url,
            None,
            json!([{"jsonrpc": "2.0", "method": "notifications/initialized"}]),
        )
        .await;
        assert_eq!(notif_batch.status(), reqwest::StatusCode::ACCEPTED);

        // 9. SSE-only Accept on POST /mcp returns text/event-stream message frame.
        let sse_post = client
            .post(&mcp_url)
            .header("Accept", "text/event-stream")
            .json(&json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_post.status(), reqwest::StatusCode::OK);
        assert_eq!(
            sse_post
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap(),
            "text/event-stream"
        );
        let sse_body = sse_post.text().await.unwrap();
        assert!(sse_body.starts_with("event: message\ndata: "), "{sse_body}");
        assert!(sse_body.contains("\"id\":99"), "{sse_body}");

        // 10. GET /mcp without Accept: text/event-stream -> 405; unknown session -> 404.
        let no_sse = client.get(&mcp_url).send().await.unwrap();
        assert_eq!(no_sse.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
        let bad_get_session = client
            .get(&mcp_url)
            .header("Accept", "text/event-stream")
            .header("Mcp-Session-Id", "nonexistent")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_get_session.status(), reqwest::StatusCode::NOT_FOUND);

        // 11. DELETE /mcp without header -> 400; unknown session -> 404.
        let del_missing = client.delete(&mcp_url).send().await.unwrap();
        assert_eq!(del_missing.status(), reqwest::StatusCode::BAD_REQUEST);
        let del_unknown = client
            .delete(&mcp_url)
            .header("Mcp-Session-Id", "nonexistent")
            .send()
            .await
            .unwrap();
        assert_eq!(del_unknown.status(), reqwest::StatusCode::NOT_FOUND);

        // 12. Legacy `/sse` + `/message` alias works and rejects missing sessionId / bad JSON.
        let no_sid = client
            .post(format!("{base}/message"))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(no_sid.status(), reqwest::StatusCode::BAD_REQUEST);

        let mut alias_sse = client
            .get(format!("{base}/sse"))
            .header("Accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(alias_sse.status(), reqwest::StatusCode::OK);
        let ep_chunk = alias_sse.chunk().await.unwrap().unwrap();
        let endpoint = String::from_utf8(ep_chunk.to_vec())
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap()
            .to_owned();
        assert!(endpoint.starts_with("/message?sessionId="), "{endpoint}");

        let bad_legacy_json = client
            .post(format!("{base}{endpoint}"))
            .body("{invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_legacy_json.status(), reqwest::StatusCode::BAD_REQUEST);
        let err_chunk = alias_sse.chunk().await.unwrap().unwrap();
        let err_text = String::from_utf8(err_chunk.to_vec()).unwrap();
        assert!(err_text.contains("-32700"), "{err_text}");

        fx.server.stop().await;
    }

    #[tokio::test]
    async fn streamable_http_end_to_end_edit_tag_device_sync_and_delete() {
        use std::sync::Mutex;

        use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
        use crosspaste_core::platform::Platform;
        use crosspaste_storage::sync::ConnectInfo;

        struct MockSyncBridge {
            calls: Mutex<Vec<(i64, bool, String)>>,
        }
        impl McpAppBridge for MockSyncBridge {
            fn sync_paste_to_device<'a>(
                &'a self,
                paste_id: i64,
                is_file_type: bool,
                device_id: &'a str,
            ) -> McpSyncFuture<'a> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((paste_id, is_file_type, device_id.to_owned()));
                Box::pin(async { Ok(()) })
            }
        }

        let bridge = Arc::new(MockSyncBridge {
            calls: Mutex::new(Vec::new()),
        });
        let fx = TestFixture::with_bridge(Some(bridge.clone()));
        let port = free_port().await;
        fx.server.restart(i32::from(port)).await.unwrap();

        let tag_id = fx.tag_dao.create_paste_tag("Important", 0xFF0000).unwrap();
        fx.sync_dao
            .insert_or_update_sync_info(
                &SyncInfo {
                    app_info: AppInfo {
                        app_instance_id: "peer-laptop".into(),
                        app_version: "3.0.0".into(),
                        app_revision: "1".into(),
                        user_name: "u".into(),
                        pairing_version: Some(3),
                        max_transport_version: None,
                        tls_cert_spki_sha256: None,
                    },
                    endpoint_info: EndpointInfo {
                        device_id: "dev-1".into(),
                        device_name: "Laptop".into(),
                        platform: Platform {
                            name: Platform::MACOS.into(),
                            arch: "arm64".into(),
                            bit_mode: 64,
                            version: "15.0".into(),
                        },
                        host_info_list: Vec::new(),
                        port: 13129,
                    },
                },
                Some(&ConnectInfo {
                    network_prefix_length: 24,
                    host_address: "10.0.0.5".into(),
                }),
            )
            .unwrap();

        let mcp_url = format!("http://127.0.0.1:{port}/mcp");
        let client = reqwest::Client::new();

        // Add -> Edit -> Tag -> List devices -> Sync -> Untag -> Delete.
        let add: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "add_to_clipboard", "arguments": {"content": "draft text"}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(add["result"]["isError"].is_null());
        let paste_id = fx
            .paste_dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .unwrap()
            .id;

        let edit: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "edit_paste_item",
                    "arguments": {"id": paste_id, "content": "final text", "title": "Final"}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(edit["result"]["isError"].is_null(), "{edit}");

        let tag_add: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "add_tag_to_paste",
                    "arguments": {"paste_id": paste_id, "tag_id": tag_id}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(tag_add["result"]["isError"].is_null(), "{tag_add}");

        let devices: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "list_devices", "arguments": {"connected_only": true}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(
            devices["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("peer-laptop")
        );

        let sync_res: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "sync_paste_to_device",
                    "arguments": {"paste_id": paste_id, "device_id": "peer-laptop"}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(sync_res["result"]["isError"].is_null(), "{sync_res}");
        assert_eq!(
            *bridge.calls.lock().unwrap(),
            vec![(paste_id, false, "peer-laptop".to_owned())]
        );

        let tag_rm: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "remove_tag_from_paste",
                    "arguments": {"paste_id": paste_id, "tag": "Important"}
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(tag_rm["result"]["isError"].is_null(), "{tag_rm}");

        let delete_res: Value = mcp_post(
            &client,
            &mcp_url,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {"name": "delete_paste_item", "arguments": {"id": paste_id}}
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert!(delete_res["result"]["isError"].is_null(), "{delete_res}");
        assert!(
            fx.paste_dao
                .get_no_delete_paste_data(paste_id)
                .unwrap()
                .is_none()
        );

        fx.server.stop().await;
    }
}
