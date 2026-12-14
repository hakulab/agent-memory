//! Stdio Model Context Protocol (MCP) server exposing shared memory tools.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rmcp::handler::server::common::reject_cursor;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::service::{QuitReason, RequestContext, RoleServer, ServerInitializeError};
use rmcp::{ServerHandler, ServiceExt as _};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Builder;

use crate::paths::PathEnv;
use crate::tools::{self, ToolContext, ToolSpec};

/// Runs the newline-delimited stdio MCP server until stdin reaches EOF.
pub fn serve(cwd: &Path, env: &PathEnv) -> io::Result<()> {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let (stdin, stdout) = rmcp::transport::io::stdio();
    runtime.block_on(serve_io(stdin, stdout, cwd, env))
}

/// Runs the MCP server over arbitrary async `reader` and `writer` streams.
pub async fn serve_io<R, W>(reader: R, writer: W, cwd: &Path, env: &PathEnv) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let server = MemoryMcpServer::new(cwd.to_path_buf(), env.clone());
    let running = match server.serve((reader, writer)).await {
        Ok(running) => running,
        Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
        Err(err) => return Err(io::Error::other(err)),
    };

    match running.waiting().await {
        Ok(QuitReason::JoinError(err)) | Err(err) => Err(io::Error::other(err)),
        Ok(_) => Ok(()),
    }
}

#[derive(Debug, Clone)]
struct MemoryMcpServer {
    cwd: PathBuf,
    env: PathEnv,
}

impl MemoryMcpServer {
    fn new(cwd: PathBuf, env: PathEnv) -> Self {
        Self { cwd, env }
    }
}

impl ServerHandler for MemoryMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
        )
    }

    fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> {
        let result = reject_cursor(request.as_ref()).map(|()| {
            let tools = tools::tool_specs().into_iter().map(into_mcp_tool).collect();
            ListToolsResult::with_all_items(tools)
        });
        std::future::ready(result)
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, ErrorData>> {
        let ctx = ToolContext {
            cwd: &self.cwd,
            env: &self.env,
        };
        let arguments = Value::Object(request.arguments.unwrap_or_default());

        let result = match tools::dispatch(&ctx, &request.name, arguments) {
            Ok(result) => {
                let content = vec![ContentBlock::text(result.content)];
                let call_result = if result.is_error {
                    CallToolResult::error(content)
                } else {
                    CallToolResult::success(content)
                };
                Ok(call_result.into())
            }
            Err(err) => Err(ErrorData::invalid_params(err.to_string(), None)),
        };
        std::future::ready(result)
    }
}

fn into_mcp_tool(spec: ToolSpec) -> Tool {
    let Value::Object(map) = spec.input_schema else {
        unreachable!("tool input schema must be a JSON object");
    };
    Tool::new(spec.name, spec.description, Arc::new(map))
}

#[cfg(test)]
mod tests {
    use indoc::indoc;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio::io::{
        AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream,
        duplex,
    };
    use tokio::task::JoinHandle;

    use super::*;
    use crate::jsonrpc::{self, Response};
    use crate::test_support::test_env;

    struct McpSession {
        writer: DuplexStream,
        reader: BufReader<DuplexStream>,
        server_task: JoinHandle<io::Result<()>>,
    }

    impl McpSession {
        fn start(temp: &TempDir) -> Self {
            let env = test_env(temp);
            let cwd = temp.path().to_path_buf();
            let (writer, server_read) = duplex(64 * 1024);
            let (server_write, client_read) = duplex(64 * 1024);
            let server_task =
                tokio::spawn(async move { serve_io(server_read, server_write, &cwd, &env).await });

            Self {
                writer,
                reader: BufReader::new(client_read),
                server_task,
            }
        }

        async fn send(&mut self, line: &str) {
            self.writer.write_all(line.as_bytes()).await.unwrap();
            self.writer.write_all(b"\n").await.unwrap();
            self.writer.flush().await.unwrap();
        }

        async fn request(&mut self, line: &str) -> Response {
            self.send(line).await;
            let mut reply = String::new();
            let bytes = self.reader.read_line(&mut reply).await.unwrap();
            assert!(bytes > 0, "unexpected EOF waiting for reply to: {line}");
            serde_json::from_str(reply.trim_end()).unwrap()
        }

        async fn finish(mut self) {
            self.writer.shutdown().await.unwrap();
            let mut trailing = String::new();
            self.reader.read_to_string(&mut trailing).await.unwrap();
            assert!(
                trailing.is_empty(),
                "unexpected trailing MCP output: {trailing:?}"
            );
            self.server_task.await.unwrap().unwrap();
        }
    }

    fn block_on_test<F: Future<Output = ()>>(future: F) {
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(future);
    }

    fn run_session(temp: &TempDir, input: &str) -> Vec<Response> {
        let env = test_env(temp);
        let cwd = temp.path().to_path_buf();
        let input = input.to_owned();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();

        let raw_output = runtime.block_on(async move {
            let (mut client_write, server_read) = duplex(64 * 1024);
            let (server_write, mut client_read) = duplex(64 * 1024);

            let server_task =
                tokio::spawn(async move { serve_io(server_read, server_write, &cwd, &env).await });

            client_write.write_all(input.as_bytes()).await.unwrap();
            client_write.shutdown().await.unwrap();

            let mut out = String::new();
            client_read.read_to_string(&mut out).await.unwrap();
            server_task.await.unwrap().unwrap();
            out
        });

        raw_output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn response_by_id(responses: &[Response], id: u64) -> &Response {
        responses
            .iter()
            .find(|response| response.id == json!(id))
            .unwrap_or_else(|| panic!("missing response for id {id}: {responses:?}"))
    }

    #[test]
    fn initialize_negotiates_protocol_version_and_handles_notifications_and_ping() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}
            {"jsonrpc":"2.0","method":"notifications/initialized"}
            {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":99}}
            {"jsonrpc":"2.0","method":"notifications/unknown_event","params":{"extra":true}}
            {"jsonrpc":"2.0","id":2,"method":"ping"}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 2);
        let init = response_by_id(&responses, 1).result.as_ref().unwrap();
        assert_eq!(init["protocolVersion"], "2024-11-05");
        assert_eq!(init["serverInfo"]["name"], "agent-memory");
        assert_eq!(init["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(init["capabilities"]["tools"].is_object());
        assert_eq!(response_by_id(&responses, 2).result, Some(json!({})));
    }

    #[test]
    fn initialize_falls_back_to_latest_version_for_unknown_client_version() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].result.as_ref().unwrap()["protocolVersion"],
            "2025-11-25"
        );
    }

    #[test]
    fn empty_eof_before_initialize_exits_cleanly() {
        let temp = TempDir::new().unwrap();

        let responses = run_session(&temp, "");

        assert_eq!(responses, Vec::new());
    }

    #[test]
    fn tools_list_and_tools_call_execute_memory_workflow_and_format_errors() {
        let temp = TempDir::new().unwrap();

        block_on_test(async {
            let mut session = McpSession::start(&temp);

            let init = session
                .request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}"#)
                .await;
            assert_eq!(init.id, json!(1));
            session
                .send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .await;

            let list_tools = session
                .request(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
                .await;
            assert_eq!(list_tools.id, json!(2));
            let listed = list_tools.result.as_ref().unwrap()["tools"]
                .as_array()
                .unwrap();
            assert_eq!(listed.len(), 7);
            assert!(listed.iter().all(|tool| {
                tool.get("inputSchema").is_some() && tool.get("input_schema").is_none()
            }));

            let write = session
                .request(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_write","arguments":{"name":"MCP Note","description":"Created via MCP","body":"MCP body.\n"}}}"#)
                .await;
            assert_eq!(write.id, json!(3));
            let write_result = write.result.as_ref().unwrap();
            assert_eq!(write_result["isError"], false);
            assert_eq!(write_result["content"][0]["type"], "text");

            let read = session
                .request(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_read","arguments":{"slug":"mcp-note"}}}"#)
                .await;
            assert_eq!(read.id, json!(4));
            let read_result = read.result.as_ref().unwrap();
            assert_eq!(read_result["isError"], false);
            let read_text = read_result["content"][0]["text"].as_str().unwrap();
            let read_payload: Value = serde_json::from_str(read_text).unwrap();
            assert_eq!(read_payload["slug"], "mcp-note");
            assert_eq!(read_payload["body"], "MCP body.\n");

            let list = session
                .request(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"memory_list"}}"#)
                .await;
            assert_eq!(list.id, json!(5));
            let list_result = list.result.as_ref().unwrap();
            assert_eq!(list_result["isError"], false);
            let list_text = list_result["content"][0]["text"].as_str().unwrap();
            let list_payload: Value = serde_json::from_str(list_text).unwrap();
            assert_eq!(list_payload.as_array().unwrap().len(), 1);
            assert_eq!(list_payload[0]["slug"], "mcp-note");

            let missing = session
                .request(r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"memory_read","arguments":{"slug":"missing"}}}"#)
                .await;
            assert_eq!(missing.id, json!(6));
            let missing_result = missing.result.as_ref().unwrap();
            assert_eq!(missing_result["isError"], true);
            assert!(
                missing_result["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("memory not found")
            );

            session.finish().await;
        });
    }

    #[test]
    fn tools_list_rejects_non_null_cursor() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}
            {"jsonrpc":"2.0","method":"notifications/initialized"}
            {"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"next-page"}}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 2);
        assert_eq!(
            response_by_id(&responses, 2).error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
    }

    #[test]
    fn server_returns_jsonrpc_errors_and_ignores_malformed_json() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}
            {"jsonrpc":"2.0","method":"notifications/initialized"}
            {"jsonrpc":"2.0","id":2,"method":"unknown/method"}
            {"jsonrpc":"2.0","id":3,"method":"tools/call"}
            {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}
            {"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"memory_read","arguments":{}}}
            {not valid json
            {"jsonrpc":"2.0","id":6,"method":"ping"}
            "#
        };

        let responses = run_session(&temp, input);

        assert_eq!(responses.len(), 6);
        assert_eq!(
            response_by_id(&responses, 2).error.as_ref().unwrap().code,
            jsonrpc::METHOD_NOT_FOUND
        );
        assert_eq!(
            response_by_id(&responses, 3).error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            response_by_id(&responses, 4).error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            response_by_id(&responses, 5).error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(response_by_id(&responses, 6).result, Some(json!({})));
    }
}
