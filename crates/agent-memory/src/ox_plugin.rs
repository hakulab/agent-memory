//! Stdio `ox-protocol` v1 plugin server for memory tools, prompts, commands, and hooks.

mod commands;
mod prompts;
mod protocol;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use self::commands::{handle_dream_command, handle_memory_command, plugin_commands};
use self::prompts::{build_prompt_sections, handle_session_end, handle_session_start};
use self::protocol::{
    CommandInvokeParams, HookErrorPolicy, HookEvent, HookInvokeParams, InitializeParams,
    PluginConfigInput, PluginHint, PluginHookResult, PluginHookSubscription, PluginManifest,
    PromptSectionsParams, ToolCallParams, ToolCallResult,
};
use crate::jsonrpc::{
    JSONRPC_VERSION, Request, Response, RpcError, encode_ok, parse_optional_params, parse_request,
    parse_required_params, read_line, write_message,
};
use crate::paths::{PathEnv, StorePaths};
use crate::store::Store;
use crate::tools::{self, ToolContext};

const PROTOCOL_VERSION: u32 = 1;
const HOST_METHOD_EMIT_HINT: &str = "host/emit_hint";

struct PluginServer<'a, R, W> {
    reader: R,
    writer: W,
    default_cwd: &'a Path,
    env: &'a PathEnv,
    config: PluginConfigInput,
    next_host_id: u64,
    pending_requests: VecDeque<Request>,
    should_exit: bool,
}

/// Runs the newline-delimited stdio `ox-protocol` v1 plugin server until `shutdown` or EOF.
pub fn serve<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    default_cwd: &Path,
    env: &PathEnv,
) -> io::Result<()> {
    let mut server = PluginServer {
        reader,
        writer,
        default_cwd,
        env,
        config: PluginConfigInput::default(),
        next_host_id: 1,
        pending_requests: VecDeque::new(),
        should_exit: false,
    };
    server.run()
}

impl<R: BufRead, W: Write> PluginServer<'_, R, W> {
    fn run(&mut self) -> io::Result<()> {
        while !self.should_exit {
            let request = if let Some(queued) = self.pending_requests.pop_front() {
                queued
            } else {
                let Some(line) = read_line(&mut self.reader)? else {
                    break;
                };
                match parse_request(&line) {
                    Ok(req) => req,
                    Err(error_response) => {
                        write_message(&mut self.writer, error_response.as_ref())?;
                        continue;
                    }
                }
            };

            if let Some(reply) = self.handle_request(request)? {
                write_message(&mut self.writer, &reply)?;
            }
        }

        Ok(())
    }

    fn handle_request(&mut self, request: Request) -> io::Result<Option<Response>> {
        let Some(id) = request.id else {
            return Ok(None);
        };

        let response = match request.method.as_str() {
            "initialize" => self.handle_initialize(id, request.params),
            "shutdown" => {
                self.should_exit = true;
                Response::ok(id, json!({}))
            }
            "prompt/sections" => self.handle_prompt_sections(id, request.params),
            "tool/call" => self.handle_tool_call(id, request.params),
            "command/invoke" => self.handle_command_invoke(id, request.params),
            "hook/invoke" => self.handle_hook_invoke(id, request.params)?,
            other => Response::err(id, RpcError::method_not_found(other)),
        };

        Ok(Some(response))
    }

    fn handle_initialize(&mut self, id: Value, params: Option<Value>) -> Response {
        let parsed: InitializeParams = match parse_optional_params("initialize", params) {
            Ok(parsed) => parsed,
            Err(err) => return Response::err(id, err),
        };

        if let Some(version) = parsed.protocol_version
            && version != PROTOCOL_VERSION
        {
            return Response::err(
                id,
                RpcError::invalid_params(format!(
                    "unsupported protocol_version `{version}`: expected `{PROTOCOL_VERSION}`"
                )),
            );
        }

        if let Some(config) = parsed.config {
            self.config = config;
        }

        let manifest = PluginManifest {
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            tools: tools::tool_specs(),
            commands: plugin_commands(),
            hooks: vec![
                PluginHookSubscription {
                    event: HookEvent::SessionStart,
                    on_error: HookErrorPolicy::Allow,
                },
                PluginHookSubscription {
                    event: HookEvent::SessionEnd,
                    on_error: HookErrorPolicy::Allow,
                },
            ],
        };

        encode_ok(id, &manifest)
    }

    fn handle_prompt_sections(&self, id: Value, params: Option<Value>) -> Response {
        let parsed: PromptSectionsParams = match parse_optional_params("prompt/sections", params) {
            Ok(parsed) => parsed,
            Err(err) => return Response::err(id, err),
        };

        let trusted = parsed.trusted != Some(false);
        let paths = if trusted {
            let cwd = parsed.cwd.as_deref().unwrap_or(self.default_cwd);
            StorePaths::resolve(cwd, self.env)
        } else {
            StorePaths::resolve_user_only(self.env)
        };
        let paths = match paths {
            Ok(paths) => paths,
            Err(err) => return Response::err(id, RpcError::internal_error(err.to_string())),
        };
        let store = Store::from_paths(paths);

        let result = match build_prompt_sections(&store, trusted) {
            Ok(result) => result,
            Err(err) => return Response::err(id, RpcError::internal_error(err.to_string())),
        };

        encode_ok(id, &result)
    }

    fn handle_tool_call(&self, id: Value, params: Option<Value>) -> Response {
        let call: ToolCallParams = match parse_required_params("tool/call", params) {
            Ok(call) => call,
            Err(err) => return Response::err(id, err),
        };

        let cwd = call.cwd.as_deref().unwrap_or(self.default_cwd);
        let ctx = ToolContext {
            cwd,
            env: self.env,
            trusted: call.trusted != Some(false),
        };
        let arguments = call.arguments.unwrap_or_else(|| json!({}));

        match tools::dispatch(&ctx, &call.name, arguments) {
            Ok(result) => encode_ok(
                id,
                &ToolCallResult {
                    content: result.content,
                    is_error: result.is_error,
                    display: result.display.map(Value::String),
                },
            ),
            Err(err) => Response::err(id, RpcError::invalid_params(err.to_string())),
        }
    }

    fn handle_command_invoke(&self, id: Value, params: Option<Value>) -> Response {
        let call: CommandInvokeParams = match parse_required_params("command/invoke", params) {
            Ok(call) => call,
            Err(err) => return Response::err(id, err),
        };

        let cwd_override = call.context.and_then(|ctx| ctx.cwd);
        let cwd = cwd_override.as_deref().unwrap_or(self.default_cwd);
        let raw_args = call.args.unwrap_or_default();
        let trusted = call.trusted != Some(false);

        let output = match call.name.as_str() {
            "memory" => match handle_memory_command(cwd, self.env, &raw_args, trusted) {
                Ok(out) => out,
                Err(err) => return Response::err(id, RpcError::internal_error(err.to_string())),
            },
            "dream" => {
                match handle_dream_command(cwd, self.env, &self.config, &raw_args, trusted) {
                    Ok(out) => out,
                    Err(err) => {
                        return Response::err(id, RpcError::internal_error(err.to_string()));
                    }
                }
            }
            other => {
                return Response::err(
                    id,
                    RpcError::invalid_params(format!("unknown command: {other}")),
                );
            }
        };

        encode_ok(id, &output)
    }

    fn handle_hook_invoke(&mut self, id: Value, params: Option<Value>) -> io::Result<Response> {
        let hook: HookInvokeParams = match parse_required_params("hook/invoke", params) {
            Ok(hook) => hook,
            Err(err) => return Ok(Response::err(id, err)),
        };

        if hook.trusted == Some(false) {
            return Ok(encode_ok(id, &PluginHookResult::default()));
        }

        let cwd = hook.cwd.as_deref().unwrap_or(self.default_cwd);
        let now = Timestamp::now();

        let outcome = match hook.event.as_str() {
            "SessionStart" => handle_session_start(cwd, self.env, &self.config, now),
            "SessionEnd" => handle_session_end(cwd, self.env, &self.config, now),
            _ => Ok((PluginHookResult::default(), None)),
        };

        let (payload, hint) = match outcome {
            Ok(outcome) => outcome,
            Err(err) => return Ok(Response::err(id, RpcError::internal_error(err.to_string()))),
        };

        if let Some(hint) = hint {
            self.emit_hint(&hint)?;
        }

        Ok(encode_ok(id, &payload))
    }

    fn emit_hint(&mut self, hint: &PluginHint) -> io::Result<()> {
        _ = self.call_host::<_, Value>(HOST_METHOD_EMIT_HINT, hint)?;
        Ok(())
    }

    fn call_host<P: Serialize, Res: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
    ) -> io::Result<std::result::Result<Res, RpcError>> {
        let host_id = self.next_host_id;
        let id = Value::String(format!("agent-memory-{host_id}"));
        self.next_host_id += 1;

        let encoded_params = serde_json::to_value(params)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let request = Request {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: Some(id.clone()),
            method: method.to_owned(),
            params: Some(encoded_params),
        };
        write_message(&mut self.writer, &request)?;

        while let Some(line) = read_line(&mut self.reader)? {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(obj) = value.as_object() else {
                continue;
            };

            if obj.contains_key("method") {
                match parse_request(&line) {
                    Ok(incoming) if !incoming.is_notification() => {
                        self.pending_requests.push_back(incoming);
                    }
                    Ok(_) => {}
                    Err(error_response) => {
                        write_message(&mut self.writer, error_response.as_ref())?;
                    }
                }
                continue;
            }

            let Ok(response) = serde_json::from_value::<Response>(value) else {
                continue;
            };
            if response.id != id {
                continue;
            }

            if let Some(err) = response.error {
                return Ok(Err(err));
            }
            let payload = response.result.unwrap_or(Value::Null);
            return match serde_json::from_value::<Res>(payload) {
                Ok(parsed) => Ok(Ok(parsed)),
                Err(err) => Ok(Err(RpcError::internal_error(format!(
                    "invalid `{method}` response: {err}"
                )))),
            };
        }

        Ok(Err(RpcError::internal_error(format!(
            "host closed stream before responding to `{method}`"
        ))))
    }
}
