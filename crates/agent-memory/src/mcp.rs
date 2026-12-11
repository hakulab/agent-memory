//! Stdio Model Context Protocol (MCP) server exposing shared memory tools.

use std::io::{self, BufRead, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::jsonrpc::{
    Request, Response, RpcError, parse_optional_params, parse_request, read_line, write_message,
};
use crate::paths::PathEnv;
use crate::tools::{self, ToolContext, ToolSpec};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = SUPPORTED_PROTOCOL_VERSIONS[0];

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol_version: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitializeResult {
    protocol_version: String,
    capabilities: ServerCapabilities,
    server_info: ServerInfo,
}

#[derive(Debug, Serialize)]
struct ServerCapabilities {
    tools: Value,
}

#[derive(Debug, Serialize)]
struct ServerInfo {
    name: &'static str,
    version: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct McpTool {
    name: &'static str,
    description: &'static str,
    input_schema: Value,
}

impl From<ToolSpec> for McpTool {
    fn from(spec: ToolSpec) -> Self {
        Self {
            name: spec.name,
            description: spec.description,
            input_schema: spec.input_schema,
        }
    }
}

#[derive(Debug, Serialize)]
struct ToolsListResult {
    tools: Vec<McpTool>,
}

#[derive(Debug, Deserialize)]
struct ToolCallParams {
    name: String,
    arguments: Option<Value>,
}

#[derive(Debug, Serialize)]
struct TextContent {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolCallResult {
    content: Vec<TextContent>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
}

/// Runs the newline-delimited stdio MCP server until `reader` reaches EOF.
pub fn serve<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    cwd: &Path,
    env: &PathEnv,
) -> io::Result<()> {
    let ctx = ToolContext { cwd, env };

    while let Some(line) = read_line(&mut reader)? {
        let response = match parse_request(&line) {
            Ok(request) => handle_request(&ctx, request),
            Err(error_response) => Some(error_response),
        };
        if let Some(reply) = response {
            write_message(&mut writer, &reply)?;
        }
    }

    Ok(())
}

fn handle_request(ctx: &ToolContext<'_>, request: Request) -> Option<Response> {
    if matches!(
        request.method.as_str(),
        "notifications/initialized" | "notifications/cancelled"
    ) {
        return None;
    }

    let id = request.id?;

    let response = match request.method.as_str() {
        "initialize" => handle_initialize(id, request.params),
        "ping" => Response::ok(id, json!({})),
        "tools/list" => handle_tools_list(id),
        "tools/call" => handle_tools_call(ctx, id, request.params),
        other => Response::err(id, RpcError::method_not_found(other)),
    };

    Some(response)
}

fn handle_initialize(id: Value, params: Option<Value>) -> Response {
    let parsed: InitializeParams = match parse_optional_params("initialize", params) {
        Ok(parsed) => parsed,
        Err(err) => return Response::err(id, err),
    };

    let protocol_version = parsed
        .protocol_version
        .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(&version.as_str()))
        .unwrap_or_else(|| DEFAULT_PROTOCOL_VERSION.to_owned());

    let result = InitializeResult {
        protocol_version,
        capabilities: ServerCapabilities { tools: json!({}) },
        server_info: ServerInfo {
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
        },
    };

    encode_ok(id, &result)
}

fn handle_tools_list(id: Value) -> Response {
    let tools = tools::tool_specs().into_iter().map(McpTool::from).collect();
    encode_ok(id, &ToolsListResult { tools })
}

fn handle_tools_call(ctx: &ToolContext<'_>, id: Value, params: Option<Value>) -> Response {
    let Some(raw_params) = params else {
        return Response::err(
            id,
            RpcError::invalid_params("missing params for `tools/call`"),
        );
    };

    let call: ToolCallParams = match serde_json::from_value(raw_params) {
        Ok(call) => call,
        Err(err) => {
            return Response::err(
                id,
                RpcError::invalid_params(format!("invalid params for `tools/call`: {err}")),
            );
        }
    };

    let arguments = call.arguments.unwrap_or_else(|| json!({}));
    match tools::dispatch(ctx, &call.name, arguments) {
        Ok(result) => encode_ok(
            id,
            &ToolCallResult {
                content: vec![TextContent {
                    kind: "text",
                    text: result.content,
                }],
                is_error: result.is_error,
            },
        ),
        Err(err) => Response::err(id, RpcError::invalid_params(err.to_string())),
    }
}

fn encode_ok<T: Serialize>(id: Value, payload: &T) -> Response {
    match serde_json::to_value(payload) {
        Ok(value) => Response::ok(id, value),
        Err(err) => Response::err(
            id,
            RpcError::internal_error(format!("failed to serialize response: {err}")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use indoc::indoc;
    use tempfile::TempDir;

    use super::*;
    use crate::jsonrpc;

    fn test_env(temp: &TempDir) -> PathEnv {
        PathEnv {
            home: Some(temp.path().join("home")),
            xdg_data_home: Some(temp.path().join("data")),
            xdg_cache_home: Some(temp.path().join("cache")),
            agent_memory_dir: Some(temp.path().join("project")),
            agent_memory_cache_dir: None,
        }
    }

    fn run_session(temp: &TempDir, input: &str) -> Vec<Response> {
        let env = test_env(temp);
        let mut out = Vec::new();
        serve(Cursor::new(input.as_bytes()), &mut out, temp.path(), &env).unwrap();

        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn initialize_negotiates_protocol_version_and_handles_notifications_and_ping() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}
            {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}
            {"jsonrpc":"2.0","method":"notifications/initialized"}
            {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":99}}
            {"jsonrpc":"2.0","method":"notifications/unknown"}
            {"jsonrpc":"2.0","id":3,"method":"ping"}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 3);
        assert_eq!(
            responses[0].result.as_ref().unwrap()["protocolVersion"],
            "2024-11-05"
        );
        assert_eq!(
            responses[1].result.as_ref().unwrap()["protocolVersion"],
            "2025-03-26"
        );
        assert_eq!(
            responses[1].result.as_ref().unwrap()["serverInfo"]["name"],
            "agent-memory"
        );
        assert_eq!(responses[2].result, Some(json!({})));
    }

    #[test]
    fn tools_list_and_tools_call_execute_memory_workflow_and_format_errors() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"tools/list"}
            {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_write","arguments":{"name":"MCP Note","description":"Created via MCP","body":"MCP body.\n"}}}
            {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_read","arguments":{"slug":"mcp-note"}}}
            {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_read","arguments":{"slug":"missing"}}}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 4);
        let listed = responses[0].result.as_ref().unwrap()["tools"]
            .as_array()
            .unwrap();
        assert_eq!(listed.len(), 7);
        assert!(listed[0].get("inputSchema").is_some());
        assert!(listed[0].get("input_schema").is_none());

        let write_result = responses[1].result.as_ref().unwrap();
        assert!(write_result.get("isError").is_none());
        assert_eq!(write_result["content"][0]["type"], "text");

        let read_text = responses[2].result.as_ref().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap();
        let read_payload: Value = serde_json::from_str(read_text).unwrap();
        assert_eq!(read_payload["slug"], "mcp-note");
        assert_eq!(read_payload["body"], "MCP body.\n");

        let missing_result = responses[3].result.as_ref().unwrap();
        assert_eq!(missing_result["isError"], true);
        assert!(
            missing_result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("memory not found")
        );
    }

    #[test]
    fn server_returns_jsonrpc_errors_for_invalid_json_unknown_methods_and_bad_params() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {broken
            {"jsonrpc":"2.0","id":1,"method":"unknown/method"}
            {"jsonrpc":"2.0","id":2,"method":"tools/call"}
            {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}
            {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_read","arguments":{}}}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 5);
        assert_eq!(
            responses[0].error.as_ref().unwrap().code,
            jsonrpc::PARSE_ERROR
        );
        assert_eq!(
            responses[1].error.as_ref().unwrap().code,
            jsonrpc::METHOD_NOT_FOUND
        );
        assert_eq!(
            responses[2].error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            responses[3].error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            responses[4].error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
    }
}
