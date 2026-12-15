//! Stdio Model Context Protocol (MCP) server exposing shared memory tools.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rmcp::handler::server::common::reject_cursor;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool, ToolAnnotations,
};
use rmcp::service::{QuitReason, RequestContext, RoleServer, ServerInitializeError};
use rmcp::{ServerHandler, ServiceExt as _};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Builder;

use crate::paths::PathEnv;
use crate::tools::{self, ToolContext, ToolSpec};

const SERVER_INSTRUCTIONS: &str = "Persistent cross-session user and project memories live in agent-memory. Use `memory_search` and `memory_read` to recall existing notes, and `memory_write` or `memory_delete` to maintain them.";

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
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(SERVER_INSTRUCTIONS)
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
            trusted: true,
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
    let mut tool = Tool::new(spec.name, spec.description, Arc::new(map));
    if spec.read_only {
        tool = tool.with_annotations(ToolAnnotations::new().read_only(true));
    }
    tool
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn get_info_list_tools_and_call_tool_execute_memory_workflow() {
        let temp = TempDir::new().unwrap();

        block_on_test(async {
            let mut session = McpSession::start(&temp);

            let init = session.initialize().await;
            let init_result = init.result.as_ref().unwrap();
            assert_eq!(init_result["serverInfo"]["name"], "agent-memory");
            assert_eq!(
                init_result["serverInfo"]["version"],
                env!("CARGO_PKG_VERSION")
            );
            assert!(init_result["capabilities"]["tools"].is_object());
            let instructions = init_result["instructions"].as_str().unwrap();
            assert!(instructions.contains("memory_search"));
            assert!(instructions.contains("memory_write"));

            let list_tools = session
                .request(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
                .await;
            assert_eq!(list_tools.id, json!(2));
            let listed = list_tools.result.as_ref().unwrap()["tools"]
                .as_array()
                .unwrap();
            let tool_names: Vec<&str> = listed
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect();
            assert_eq!(
                tool_names,
                vec![
                    "memory_list",
                    "memory_read",
                    "memory_write",
                    "memory_delete",
                    "memory_search",
                ]
            );
            assert!(listed.iter().all(|tool| tool.get("inputSchema").is_some()));
            let read_only_hints: Vec<(&str, Option<bool>)> = listed
                .iter()
                .map(|tool| {
                    (
                        tool["name"].as_str().unwrap(),
                        tool.get("annotations")
                            .and_then(|annotations| annotations.get("readOnlyHint"))
                            .and_then(Value::as_bool),
                    )
                })
                .collect();
            assert_eq!(
                read_only_hints,
                vec![
                    ("memory_list", Some(true)),
                    ("memory_read", Some(true)),
                    ("memory_write", None),
                    ("memory_delete", None),
                    ("memory_search", Some(true)),
                ]
            );
            assert!(listed[2].get("annotations").is_none());
            assert!(listed[3].get("annotations").is_none());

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
    fn empty_eof_before_initialize_exits_cleanly() {
        let temp = TempDir::new().unwrap();

        block_on_test(async {
            let session = McpSession::start(&temp);
            session.finish().await;
        });
    }

    #[test]
    fn list_tools_rejects_cursor_and_call_tool_maps_dispatch_errors() {
        let temp = TempDir::new().unwrap();

        block_on_test(async {
            let mut session = McpSession::start(&temp);
            session.initialize().await;

            let bad_cursor = session
                .request(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"next-page"}}"#)
                .await;
            assert_eq!(
                bad_cursor.error.as_ref().unwrap().code,
                jsonrpc::INVALID_PARAMS
            );

            let unknown_tool = session
                .request(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}"#)
                .await;
            assert_eq!(
                unknown_tool.error.as_ref().unwrap().code,
                jsonrpc::INVALID_PARAMS
            );

            let missing_arg = session
                .request(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_read","arguments":{}}}"#)
                .await;
            assert_eq!(
                missing_arg.error.as_ref().unwrap().code,
                jsonrpc::INVALID_PARAMS
            );

            session.finish().await;
        });
    }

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

        async fn initialize(&mut self) -> Response {
            let init = self
                .request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}"#)
                .await;
            assert_eq!(init.id, json!(1));
            self.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .await;
            init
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
}
