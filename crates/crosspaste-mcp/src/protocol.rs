//! MCP JSON-RPC 2.0 protocol types and method dispatcher, wire-compatible with
//! `io.modelcontextprotocol:kotlin-sdk` (Streamable HTTP + legacy SSE transports).

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::resources::McpResourceProvider;
use super::tools::McpToolProvider;

pub const SERVER_NAME: &str = "crosspaste-mcp-server";
pub const SERVER_VERSION: &str = "1.0.0";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

// Standard JSON-RPC 2.0 error codes
pub const ERR_PARSE: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_INTERNAL: i64 = -32603;

#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Option<Value>, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id: Some(id.unwrap_or(Value::Null)),
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }

    pub fn err_with_data(
        id: Option<Value>,
        code: i64,
        message: impl Into<String>,
        data: Value,
    ) -> Self {
        Self {
            jsonrpc: "2.0",
            id: Some(id.unwrap_or(Value::Null)),
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: Some(data),
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    pub content: Vec<ContentBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl CallToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text { text: text.into() }],
            is_error: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text {
                text: message.into(),
            }],
            is_error: Some(true),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDescriptor {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextResourceContents {
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadResourceResult {
    pub contents: Vec<TextResourceContents>,
}

pub struct McpDispatcher {
    tools: Arc<McpToolProvider>,
    resources: Arc<McpResourceProvider>,
}

impl McpDispatcher {
    pub fn new(tools: Arc<McpToolProvider>, resources: Arc<McpResourceProvider>) -> Self {
        Self { tools, resources }
    }

    /// Dispatches one JSON-RPC request. Returns `None` for notifications (no `id`).
    pub async fn handle(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let is_notification = req.id.is_none();
        if req.jsonrpc.as_deref() != Some("2.0") {
            return if is_notification {
                None
            } else {
                Some(JsonRpcResponse::err(
                    req.id,
                    ERR_INVALID_REQUEST,
                    "Invalid JSON-RPC version; expected '2.0'.",
                ))
            };
        }

        // Notifications have no id and expect no JSON-RPC response.
        let id = req.id?;

        let response = match req.method.as_str() {
            "initialize" => self.handle_initialize(id, req.params.as_ref()),
            "ping" => JsonRpcResponse::ok(id, json!({})),
            "tools/list" => {
                let tools = self.tools.list_tools();
                JsonRpcResponse::ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tools_call(id, req.params.as_ref()).await,
            "resources/list" => {
                let resources = self.resources.list_resources();
                JsonRpcResponse::ok(id, json!({ "resources": resources }))
            }
            "resources/templates/list" => {
                JsonRpcResponse::ok(id, json!({ "resourceTemplates": [] }))
            }
            "resources/read" => self.handle_resources_read(id, req.params.as_ref()).await,
            "prompts/list" => JsonRpcResponse::ok(id, json!({ "prompts": [] })),
            other => JsonRpcResponse::err(
                Some(id),
                ERR_METHOD_NOT_FOUND,
                format!("Method not found: {other}"),
            ),
        };
        Some(response)
    }

    fn handle_initialize(&self, id: Value, params: Option<&Value>) -> JsonRpcResponse {
        let requested_version = params
            .and_then(|p| p.get("protocolVersion"))
            .and_then(Value::as_str);
        let negotiated = match requested_version {
            Some(v) if SUPPORTED_PROTOCOL_VERSIONS.contains(&v) => v,
            _ => SUPPORTED_PROTOCOL_VERSIONS[0],
        };
        JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": { "listChanged": true },
                    "resources": { "subscribe": false, "listChanged": true }
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION
                }
            }),
        )
    }

    async fn handle_tools_call(&self, id: Value, params: Option<&Value>) -> JsonRpcResponse {
        let Some(params_obj) = params.and_then(Value::as_object) else {
            return JsonRpcResponse::err(Some(id), ERR_INVALID_PARAMS, "Missing params object.");
        };
        let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
            return JsonRpcResponse::err(Some(id), ERR_INVALID_PARAMS, "Missing tool 'name'.");
        };
        let arguments: Option<&Map<String, Value>> = match params_obj.get("arguments") {
            None | Some(Value::Null) => None,
            Some(Value::Object(obj)) => Some(obj),
            Some(_) => {
                return JsonRpcResponse::err(
                    Some(id),
                    ERR_INVALID_PARAMS,
                    "'arguments' must be an object.",
                );
            }
        };
        match self.tools.call_tool(name, arguments).await {
            Ok(result) => match serde_json::to_value(result) {
                Ok(val) => JsonRpcResponse::ok(id, val),
                Err(e) => JsonRpcResponse::err(Some(id), ERR_INTERNAL, e.to_string()),
            },
            Err(msg) => JsonRpcResponse::err(Some(id), ERR_INVALID_PARAMS, msg),
        }
    }

    async fn handle_resources_read(&self, id: Value, params: Option<&Value>) -> JsonRpcResponse {
        let Some(uri) = params
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("uri"))
            .and_then(Value::as_str)
        else {
            return JsonRpcResponse::err(Some(id), ERR_INVALID_PARAMS, "Missing resource 'uri'.");
        };
        match self.resources.read_resource(uri).await {
            Ok(result) => match serde_json::to_value(result) {
                Ok(val) => JsonRpcResponse::ok(id, val),
                Err(e) => JsonRpcResponse::err(Some(id), ERR_INTERNAL, e.to_string()),
            },
            Err(msg) => JsonRpcResponse::err(Some(id), ERR_INVALID_PARAMS, msg),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_platform::image::system_image_writer;
    use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
    use crosspaste_storage::{DB_NAME, Database};
    use serde_json::{Value, json};

    use super::*;
    use crate::formatter::McpPasteItemFormatter;

    fn test_dispatcher() -> (tempfile::TempDir, McpDispatcher) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db = Arc::new(Database::open(&data_dir.join(DB_NAME)).unwrap());
        let app_info = AppInfo {
            app_instance_id: "proto-test".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let path_provider = Arc::new(UserDataPathProvider::new(data_dir));
        let paste_dao = Arc::new(SqlPasteDao::new(
            app_info.clone(),
            db.clone(),
            path_provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
        let sync_dao = Arc::new(SqlSyncRuntimeInfoDao::new(db));
        let formatter = Arc::new(McpPasteItemFormatter::new(
            paste_dao.clone(),
            path_provider.clone(),
            system_image_writer(),
        ));
        let tools = Arc::new(McpToolProvider::new(
            app_info,
            paste_dao.clone(),
            tag_dao,
            sync_dao,
            path_provider,
            formatter.clone(),
            None,
        ));
        let resources = Arc::new(McpResourceProvider::new(paste_dao, formatter));
        (dir, McpDispatcher::new(tools, resources))
    }

    fn req(id: Option<Value>, method: &str, params: Option<Value>) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: Some("2.0".to_owned()),
            id,
            method: method.to_owned(),
            params,
        }
    }

    #[tokio::test]
    async fn initialize_negotiates_supported_versions_and_falls_back_to_latest() {
        let (_dir, dispatcher) = test_dispatcher();

        for &version in SUPPORTED_PROTOCOL_VERSIONS {
            let resp = dispatcher
                .handle(req(
                    Some(json!(1)),
                    "initialize",
                    Some(json!({"protocolVersion": version})),
                ))
                .await
                .unwrap();
            let result = resp.result.unwrap();
            assert_eq!(result["protocolVersion"], version);
            assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
            assert_eq!(result["serverInfo"]["version"], SERVER_VERSION);
            assert_eq!(result["capabilities"]["tools"]["listChanged"], true);
            assert_eq!(result["capabilities"]["resources"]["subscribe"], false);
        }

        for params in [
            None,
            Some(json!({})),
            Some(json!({"protocolVersion": "1999-01-01"})),
            Some(json!({"protocolVersion": 2025})),
        ] {
            let resp = dispatcher
                .handle(req(Some(json!("init-fallback")), "initialize", params))
                .await
                .unwrap();
            assert_eq!(resp.id, Some(json!("init-fallback")));
            assert_eq!(
                resp.result.unwrap()["protocolVersion"],
                SUPPORTED_PROTOCOL_VERSIONS[0]
            );
        }
    }

    #[tokio::test]
    async fn jsonrpc_version_validation_notifications_and_unknown_methods() {
        let (_dir, dispatcher) = test_dispatcher();

        // Wrong or missing jsonrpc on a request returns ERR_INVALID_REQUEST.
        let bad_ver = dispatcher
            .handle(JsonRpcRequest {
                jsonrpc: Some("1.0".into()),
                id: Some(json!(7)),
                method: "ping".into(),
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(bad_ver.id, Some(json!(7)));
        assert_eq!(bad_ver.error.unwrap().code, ERR_INVALID_REQUEST);

        let missing_ver = dispatcher
            .handle(JsonRpcRequest {
                jsonrpc: None,
                id: Some(json!(8)),
                method: "ping".into(),
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(missing_ver.error.unwrap().code, ERR_INVALID_REQUEST);

        // Notifications (including bad-version notifications) produce no response.
        assert!(
            dispatcher
                .handle(JsonRpcRequest {
                    jsonrpc: Some("1.0".into()),
                    id: None,
                    method: "notifications/initialized".into(),
                    params: None,
                })
                .await
                .is_none()
        );
        assert!(
            dispatcher
                .handle(req(None, "notifications/initialized", None))
                .await
                .is_none()
        );

        // Standard discovery methods.
        assert_eq!(
            dispatcher
                .handle(req(Some(json!(1)), "ping", None))
                .await
                .unwrap()
                .result,
            Some(json!({}))
        );
        assert_eq!(
            dispatcher
                .handle(req(Some(json!(2)), "resources/templates/list", None))
                .await
                .unwrap()
                .result,
            Some(json!({"resourceTemplates": []}))
        );
        assert_eq!(
            dispatcher
                .handle(req(Some(json!(3)), "prompts/list", None))
                .await
                .unwrap()
                .result,
            Some(json!({"prompts": []}))
        );

        // Unknown method returns ERR_METHOD_NOT_FOUND.
        let unknown = dispatcher
            .handle(req(Some(json!(4)), "nonexistent/method", None))
            .await
            .unwrap();
        assert_eq!(unknown.error.unwrap().code, ERR_METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn tools_call_and_resources_read_validate_params_and_errors() {
        let (_dir, dispatcher) = test_dispatcher();

        // Malformed tools/call parameters -> ERR_INVALID_PARAMS.
        for bad_params in [
            None,
            Some(json!("not-an-object")),
            Some(json!({})),
            Some(json!({"name": 123})),
            Some(json!({"name": "list_tags", "arguments": [1, 2]})),
            Some(json!({"name": "list_tags", "arguments": "raw"})),
            Some(json!({"name": "unknown_tool", "arguments": {}})),
        ] {
            let resp = dispatcher
                .handle(req(Some(json!(1)), "tools/call", bad_params.clone()))
                .await
                .unwrap();
            assert_eq!(
                resp.error.as_ref().map(|e| e.code),
                Some(ERR_INVALID_PARAMS),
                "expected ERR_INVALID_PARAMS for {bad_params:?}"
            );
        }

        // Omitted and null arguments are both valid on tools/call.
        for args_params in [
            json!({"name": "list_tags"}),
            json!({"name": "list_tags", "arguments": null}),
        ] {
            let resp = dispatcher
                .handle(req(Some(json!(2)), "tools/call", Some(args_params)))
                .await
                .unwrap();
            assert!(resp.error.is_none());
            assert_eq!(resp.result.unwrap()["content"][0]["text"], "No tags found.");
        }

        // Tool-level validation failure returns JSON-RPC ok with isError=true (MCP contract).
        let tool_err = dispatcher
            .handle(req(
                Some(json!(3)),
                "tools/call",
                Some(json!({"name": "delete_paste_item", "arguments": {"id": 999}})),
            ))
            .await
            .unwrap();
        assert!(tool_err.error.is_none());
        assert_eq!(tool_err.result.unwrap()["isError"], true);

        // resources/list + resources/read validation.
        let list = dispatcher
            .handle(req(Some(json!(4)), "resources/list", None))
            .await
            .unwrap()
            .result
            .unwrap();
        let uris: Vec<&str> = list["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect();
        assert_eq!(uris, vec!["clipboard://latest", "clipboard://stats"]);

        for bad_res in [
            None,
            Some(json!({})),
            Some(json!({"uri": 42})),
            Some(json!({"uri": "clipboard://secret"})),
        ] {
            let resp = dispatcher
                .handle(req(Some(json!(5)), "resources/read", bad_res.clone()))
                .await
                .unwrap();
            assert_eq!(
                resp.error.as_ref().map(|e| e.code),
                Some(ERR_INVALID_PARAMS),
                "expected ERR_INVALID_PARAMS for {bad_res:?}"
            );
        }
    }
}
