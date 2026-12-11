//! Stdio `ox-protocol` v1 plugin server for memory tools, prompts, commands, and hooks.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use indoc::formatdoc;
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::fs_util::resolve_repo_root;
use crate::index::{MemoryIndex, SearchHit, SearchQuery};
use crate::jsonrpc::{
    JSONRPC_VERSION, METHOD_NOT_FOUND, Request, Response, RpcError, encode_ok,
    parse_optional_params, parse_request, parse_required_params, read_line, write_message,
};
use crate::markdown::{MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, render_memory_md};
use crate::model::{Memory, MemoryScope, MemoryStatus};
use crate::paths::{PathEnv, StorePaths};
use crate::state::{ConsolidateLock, DreamState};
use crate::store::Store;
use crate::tools::{self, ToolContext, ToolSpec};
use crate::verify::{VerifyOptions, VerifyOutcome, VerifyReport, verify_store};

const PROTOCOL_VERSION: u32 = 1;
const DEFAULT_AUTO_DREAM_SESSIONS: u64 = 5;
const DEFAULT_AUTO_DREAM_HOURS: u64 = 24;
const HOST_METHOD_COMPLETE: &str = "host/complete";
const HOST_METHOD_EMIT_HINT: &str = "host/emit_hint";

#[derive(Debug, Default, Deserialize)]
struct InitializeParams {
    protocol_version: Option<u32>,
    config: Option<PluginConfigInput>,
    state_db_path: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct PluginConfigInput {
    auto_dream_sessions: Option<u64>,
    auto_dream_hours: Option<u64>,
    dream_profile: Option<String>,
    dream_model: Option<String>,
    dream_max_tokens: Option<u32>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum DreamModelTarget {
    #[default]
    Default,
    Profile(String),
    Model(String),
}

#[derive(Debug, Clone)]
struct PluginRuntimeConfig {
    auto_dream_sessions: u64,
    auto_dream_hours: u64,
    dream_target: DreamModelTarget,
    dream_max_tokens: Option<u32>,
}

impl Default for PluginRuntimeConfig {
    fn default() -> Self {
        Self {
            auto_dream_sessions: DEFAULT_AUTO_DREAM_SESSIONS,
            auto_dream_hours: DEFAULT_AUTO_DREAM_HOURS,
            dream_target: DreamModelTarget::Default,
            dream_max_tokens: None,
        }
    }
}

impl TryFrom<PluginConfigInput> for PluginRuntimeConfig {
    type Error = RpcError;

    fn try_from(input: PluginConfigInput) -> std::result::Result<Self, Self::Error> {
        let dream_target = match (input.dream_profile, input.dream_model) {
            (Some(_), Some(_)) => {
                return Err(RpcError::invalid_params(
                    "`dream_profile` and `dream_model` cannot both be set",
                ));
            }
            (Some(profile), None) => DreamModelTarget::Profile(profile),
            (None, Some(model)) => DreamModelTarget::Model(model),
            (None, None) => DreamModelTarget::Default,
        };

        Ok(Self {
            auto_dream_sessions: input
                .auto_dream_sessions
                .unwrap_or(DEFAULT_AUTO_DREAM_SESSIONS),
            auto_dream_hours: input.auto_dream_hours.unwrap_or(DEFAULT_AUTO_DREAM_HOURS),
            dream_target,
            dream_max_tokens: input.dream_max_tokens,
        })
    }
}

#[derive(Debug, Serialize)]
struct PluginManifest {
    name: &'static str,
    version: &'static str,
    tools: Vec<ToolDefinition>,
    commands: Vec<PluginCommand>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hooks: Vec<PluginHookSubscription>,
}

#[derive(Debug, Serialize)]
struct ToolDefinition {
    name: &'static str,
    description: &'static str,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_arg: Option<&'static str>,
}

impl From<ToolSpec> for ToolDefinition {
    fn from(spec: ToolSpec) -> Self {
        Self {
            name: spec.name,
            description: spec.description,
            input_schema: spec.input_schema,
            display_arg: spec.display_arg,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ToolCallParams {
    name: String,
    arguments: Option<Value>,
    cwd: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct ToolCallResult {
    content: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct PromptSectionsParams {
    cwd: Option<PathBuf>,
    trusted: Option<bool>,
}

#[derive(Debug, Serialize)]
struct PromptSectionsResult {
    sections: Vec<PromptSection>,
}

#[derive(Debug, Serialize)]
struct PromptSection {
    name: &'static str,
    content: String,
}

#[derive(Debug, Serialize)]
struct PluginCommand {
    name: &'static str,
    description: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    arguments: Vec<PluginCommandArg>,
}

#[derive(Debug, Serialize)]
struct PluginCommandArg {
    name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    required: bool,
}

#[derive(Debug, Default, Deserialize)]
struct PluginCommandContext {
    cwd: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct CommandInvokeParams {
    name: String,
    args: Option<String>,
    context: Option<PluginCommandContext>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PluginCommandOutputMode {
    Markdown,
    System,
}

#[derive(Debug, Serialize)]
struct PluginCommandOutput {
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    mode: PluginCommandOutputMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum HookEvent {
    SessionStart,
    SessionEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum HookErrorPolicy {
    Allow,
}

#[derive(Debug, Serialize)]
struct PluginHookSubscription {
    event: HookEvent,
    on_error: HookErrorPolicy,
}

#[derive(Debug, Deserialize)]
struct HookInvokeParams {
    event: String,
    cwd: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginHookResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    hook_specific_output: Option<HookSpecificOutput>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct HookSpecificOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_context: Option<String>,
}

#[derive(Debug, Serialize)]
struct PluginHint {
    id: String,
    text: String,
    priority: i32,
}

#[derive(Debug, Serialize)]
struct HostCompleteParams {
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct HostCompleteResult {
    content: String,
}

#[derive(Debug, Default, Clone, Copy)]
struct MemoryCounts {
    active: usize,
    stale: usize,
    superseded: usize,
    expired: usize,
}

impl MemoryCounts {
    fn total(self) -> usize {
        self.active + self.stale + self.superseded + self.expired
    }

    fn record(&mut self, status: MemoryStatus) {
        match status {
            MemoryStatus::Active => self.active += 1,
            MemoryStatus::Stale => self.stale += 1,
            MemoryStatus::Superseded => self.superseded += 1,
            MemoryStatus::Expired => self.expired += 1,
        }
    }
}

enum ServerError {
    Io(io::Error),
    App(Error),
}

impl From<io::Error> for ServerError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<Error> for ServerError {
    fn from(err: Error) -> Self {
        Self::App(err)
    }
}

struct PluginServer<'a, R, W> {
    reader: R,
    writer: W,
    default_cwd: &'a Path,
    env: &'a PathEnv,
    config: PluginRuntimeConfig,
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
        config: PluginRuntimeConfig::default(),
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
                        write_message(&mut self.writer, &error_response)?;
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
            "command/invoke" => self.handle_command_invoke(id, request.params)?,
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
            match PluginRuntimeConfig::try_from(config) {
                Ok(runtime_config) => self.config = runtime_config,
                Err(err) => return Response::err(id, err),
            }
        }
        _ = parsed.state_db_path;

        let manifest = PluginManifest {
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            tools: tools::tool_specs()
                .into_iter()
                .map(ToolDefinition::from)
                .collect(),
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

        let cwd = parsed.cwd.as_deref().unwrap_or(self.default_cwd);
        let paths = match StorePaths::resolve(cwd, self.env) {
            Ok(paths) => paths,
            Err(err) => return Response::err(id, RpcError::internal_error(err.to_string())),
        };
        let store = Store::from_paths(paths);
        let now = Timestamp::now();
        let trusted = parsed.trusted != Some(false);

        let result = match build_prompt_sections(&store, trusted, now) {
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
        let ctx = ToolContext { cwd, env: self.env };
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

    fn handle_command_invoke(&mut self, id: Value, params: Option<Value>) -> io::Result<Response> {
        let call: CommandInvokeParams = match parse_required_params("command/invoke", params) {
            Ok(call) => call,
            Err(err) => return Ok(Response::err(id, err)),
        };

        let cwd_override = call.context.and_then(|ctx| ctx.cwd);
        let cwd = cwd_override
            .as_deref()
            .unwrap_or(self.default_cwd)
            .to_path_buf();
        let raw_args = call.args.unwrap_or_default();

        let output = match call.name.as_str() {
            "memory" => match self.handle_memory_command(&cwd, &raw_args) {
                Ok(out) => out,
                Err(err) => {
                    return Ok(Response::err(id, RpcError::internal_error(err.to_string())));
                }
            },
            "dream" => match self.handle_dream_command(&cwd, &raw_args) {
                Ok(out) => out,
                Err(ServerError::App(err)) => {
                    return Ok(Response::err(id, RpcError::internal_error(err.to_string())));
                }
                Err(ServerError::Io(err)) => return Err(err),
            },
            other => {
                return Ok(Response::err(
                    id,
                    RpcError::invalid_params(format!("unknown command: {other}")),
                ));
            }
        };

        Ok(encode_ok(id, &output))
    }

    fn handle_memory_command(&self, cwd: &Path, raw_args: &str) -> Result<PluginCommandOutput> {
        let (subcommand, rest) = split_first_word(raw_args);
        let paths = StorePaths::resolve(cwd, self.env)?;
        let store = Store::from_paths(paths);
        let now = Timestamp::now();

        match subcommand {
            "" | "status" => {
                let project = count_scope_memories(&store, MemoryScope::Project, now)?;
                let user = count_scope_memories(&store, MemoryScope::User, now)?;
                let dream = store.load_dream_state()?;
                Ok(PluginCommandOutput {
                    content: render_memory_status(project, user, &dream),
                    description: Some("Memory store status".to_owned()),
                    mode: PluginCommandOutputMode::Markdown,
                })
            }
            "list" => {
                let memories: Vec<Memory> = store
                    .list_all()?
                    .into_iter()
                    .filter(|memory| memory.effective_status(now) == MemoryStatus::Active)
                    .collect();
                Ok(PluginCommandOutput {
                    content: render_memory_list(&memories),
                    description: Some(format!("{} active memories", memories.len())),
                    mode: PluginCommandOutputMode::Markdown,
                })
            }
            "search" => {
                let query_text = rest.trim();
                if query_text.is_empty() {
                    return Ok(PluginCommandOutput {
                        content: "Usage: `/memory search <query>`".to_owned(),
                        description: Some("Missing search query".to_owned()),
                        mode: PluginCommandOutputMode::System,
                    });
                }
                let mut index = MemoryIndex::open(&store.paths().cache_db)?;
                index.sync(store.paths())?;
                let hits = index.search(&SearchQuery {
                    text: query_text.to_owned(),
                    limit: Some(20),
                    ..SearchQuery::default()
                })?;
                Ok(PluginCommandOutput {
                    content: render_search_hits(query_text, &hits),
                    description: Some(format!("{} search hits", hits.len())),
                    mode: PluginCommandOutputMode::Markdown,
                })
            }
            "verify" => {
                let report = verify_store(
                    &store,
                    &VerifyOptions {
                        repo_root: resolve_repo_root(cwd),
                        scope: None,
                        slug: None,
                        apply: true,
                        refresh_commit: false,
                        now,
                    },
                )?;
                Ok(PluginCommandOutput {
                    content: render_verify_report(&report),
                    description: Some(format!(
                        "checked={}, clean={}, drifted={}",
                        report.checked, report.clean, report.drifted
                    )),
                    mode: PluginCommandOutputMode::Markdown,
                })
            }
            other => Ok(PluginCommandOutput {
                content: format!(
                    "Unknown `/memory` subcommand `{other}`. Supported: `status`, `list`, `search <query>`, `verify`."
                ),
                description: Some("Unknown memory subcommand".to_owned()),
                mode: PluginCommandOutputMode::System,
            }),
        }
    }

    fn handle_dream_command(
        &mut self,
        cwd: &Path,
        raw_args: &str,
    ) -> std::result::Result<PluginCommandOutput, ServerError> {
        let (action, _rest) = split_first_word(raw_args);
        let paths = StorePaths::resolve(cwd, self.env)?;
        let store = Store::from_paths(paths);
        let now = Timestamp::now();

        match action {
            "" | "status" => Ok(build_dream_status(&store, &self.config, now)?),
            "run" => self.run_dream(&store, now),
            other => Ok(PluginCommandOutput {
                content: format!("Unknown `/dream` action `{other}`. Supported: `status`, `run`."),
                description: Some("Unknown dream action".to_owned()),
                mode: PluginCommandOutputMode::System,
            }),
        }
    }

    fn run_dream(
        &mut self,
        store: &Store,
        now: Timestamp,
    ) -> std::result::Result<PluginCommandOutput, ServerError> {
        let _lock = match store.try_lock_consolidate() {
            Ok(lock) => lock,
            Err(Error::LockContended(_)) => {
                return Ok(PluginCommandOutput {
                    content: "Memory consolidation is already running in another session."
                        .to_owned(),
                    description: Some("Consolidation lock contended".to_owned()),
                    mode: PluginCommandOutputMode::System,
                });
            }
            Err(err) => return Err(err.into()),
        };

        let mut dream_state = store.load_dream_state()?;
        let memories = store.list_all()?;
        let prompt = build_consolidation_prompt(&memories, &dream_state, now);
        let (profile, model) = match &self.config.dream_target {
            DreamModelTarget::Default => (None, None),
            DreamModelTarget::Profile(profile) => (Some(profile.clone()), None),
            DreamModelTarget::Model(model) => (None, Some(model.clone())),
        };
        let request = HostCompleteParams {
            prompt,
            system: Some(
                "You are a concise memory consolidation assistant. Produce a structured Markdown consolidation plan and summary."
                    .to_owned(),
            ),
            profile,
            model,
            max_tokens: self.config.dream_max_tokens,
        };

        match self.call_host::<_, HostCompleteResult>(HOST_METHOD_COMPLETE, &request)? {
            Ok(result) => {
                dream_state.last_consolidated_at = Some(now);
                dream_state.sessions_since_last = 0;
                dream_state.consolidated_count += 1;
                store.save_dream_state(&dream_state)?;
                Ok(PluginCommandOutput {
                    content: result.content,
                    description: Some("Memory consolidation summary".to_owned()),
                    mode: PluginCommandOutputMode::Markdown,
                })
            }
            Err(err) if err.code == METHOD_NOT_FOUND => Ok(PluginCommandOutput {
                content: "Host does not support `host/complete`, so `/dream run` cannot invoke a model completion here."
                    .to_owned(),
                description: Some("Host completion unsupported".to_owned()),
                mode: PluginCommandOutputMode::System,
            }),
            Err(err) => Ok(PluginCommandOutput {
                content: format!("Memory consolidation failed: {}", err.message),
                description: Some("Consolidation error".to_owned()),
                mode: PluginCommandOutputMode::System,
            }),
        }
    }

    fn handle_hook_invoke(&mut self, id: Value, params: Option<Value>) -> io::Result<Response> {
        let hook: HookInvokeParams = match parse_required_params("hook/invoke", params) {
            Ok(hook) => hook,
            Err(err) => return Ok(Response::err(id, err)),
        };

        let cwd = hook
            .cwd
            .as_deref()
            .unwrap_or(self.default_cwd)
            .to_path_buf();
        let now = Timestamp::now();

        let result = match hook.event.as_str() {
            "SessionStart" => self.handle_session_start(&cwd, now),
            "SessionEnd" => self.handle_session_end(&cwd, now),
            _ => Ok(PluginHookResult::default()),
        };

        match result {
            Ok(payload) => Ok(encode_ok(id, &payload)),
            Err(ServerError::App(err)) => {
                Ok(Response::err(id, RpcError::internal_error(err.to_string())))
            }
            Err(ServerError::Io(err)) => Err(err),
        }
    }

    fn handle_session_start(
        &mut self,
        cwd: &Path,
        now: Timestamp,
    ) -> std::result::Result<PluginHookResult, ServerError> {
        let paths = StorePaths::resolve(cwd, self.env)?;
        let store = Store::from_paths(paths);
        let dream_state = store.load_dream_state()?;
        let counts = count_all_memories(&store, now)?;

        let due_reason = is_dream_due(&dream_state, &self.config, now);
        if due_reason.is_none() && counts.stale == 0 && counts.expired == 0 {
            return Ok(PluginHookResult::default());
        }

        let mut notes = Vec::new();
        if let Some(reason) = due_reason {
            notes.push(format!("auto-dream is due ({reason})"));
        }
        if counts.stale > 0 {
            notes.push(format_memory_count(counts.stale, "stale"));
        }
        if counts.expired > 0 {
            notes.push(format_memory_count(counts.expired, "expired"));
        }
        let summary = notes.join(", ");

        self.emit_hint(&PluginHint {
            id: "agent-memory:session-start".to_owned(),
            text: format!("Memory maintenance recommended ({summary}). Run /dream run."),
            priority: 10,
        })?;

        let active = counts.active;
        let stale = counts.stale;
        let expired = counts.expired;
        let context = format!(
            "Memory status: {active} active, {stale} stale, {expired} expired. {summary}. Consider running `/dream run` or `memory_verify`."
        );
        Ok(PluginHookResult {
            hook_specific_output: Some(HookSpecificOutput {
                additional_context: Some(context),
            }),
        })
    }

    fn handle_session_end(
        &mut self,
        cwd: &Path,
        now: Timestamp,
    ) -> std::result::Result<PluginHookResult, ServerError> {
        let paths = StorePaths::resolve(cwd, self.env)?;
        let store = Store::from_paths(paths);
        let mut dream_state = store.load_dream_state()?;

        dream_state.sessions_since_last += 1;
        store.save_dream_state(&dream_state)?;

        if let Some(reason) = is_dream_due(&dream_state, &self.config, now) {
            self.emit_hint(&PluginHint {
                id: "agent-memory:dream-due".to_owned(),
                text: format!("Memory consolidation is due ({reason}). Run /dream run."),
                priority: 10,
            })?;
        }

        Ok(PluginHookResult::default())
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
        let id = Value::String(format!("agent-memory-{}", self.next_host_id));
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
                        write_message(&mut self.writer, &error_response)?;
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

fn plugin_commands() -> Vec<PluginCommand> {
    vec![
        PluginCommand {
            name: "memory",
            description: "Inspect, list, search, or verify project and user memories.",
            arguments: vec![PluginCommandArg {
                name: "subcommand",
                description: Some("status | list | search <query> | verify"),
                required: false,
            }],
        },
        PluginCommand {
            name: "dream",
            description: "Check auto-dream readiness or run memory consolidation.",
            arguments: vec![PluginCommandArg {
                name: "action",
                description: Some("status | run"),
                required: false,
            }],
        },
    ]
}

fn build_prompt_sections(
    store: &Store,
    trusted: bool,
    now: Timestamp,
) -> Result<PromptSectionsResult> {
    let user_md = render_active_scope_index(store, MemoryScope::User, now)?;
    if !trusted {
        let Some(user_index) = user_md else {
            return Ok(PromptSectionsResult {
                sections: Vec::new(),
            });
        };
        let content = formatdoc! {"
            ## User Memory

            {user_index}
            Use `memory_search` or `memory_read` for user-scoped notes when relevant.
            "
        };
        return Ok(PromptSectionsResult {
            sections: vec![PromptSection {
                name: "memory",
                content,
            }],
        });
    }

    let project_md = render_active_scope_index(store, MemoryScope::Project, now)?;
    let mut content = String::new();
    if let Some(project_index) = project_md {
        content.push_str("## Project Memory\n\n");
        content.push_str(&project_index);
        content.push('\n');
    }
    if let Some(user_index) = user_md {
        content.push_str("## User Memory\n\n");
        content.push_str(&user_index);
        content.push('\n');
    }
    content.push_str(
        "Use `memory_search` and `memory_read` before repeating discoveries, `memory_write` or `memory_supersede` to record durable facts, and `memory_verify` when file paths or symbols may have drifted.\n",
    );

    Ok(PromptSectionsResult {
        sections: vec![PromptSection {
            name: "memory",
            content,
        }],
    })
}

fn render_active_scope_index(
    store: &Store,
    scope: MemoryScope,
    now: Timestamp,
) -> Result<Option<String>> {
    let memories = store.list(scope)?;
    let has_active = memories
        .iter()
        .any(|memory| memory.effective_status(now) == MemoryStatus::Active);
    if !has_active {
        return Ok(None);
    }
    Ok(Some(render_memory_md(&memories, now)))
}

fn count_scope_memories(store: &Store, scope: MemoryScope, now: Timestamp) -> Result<MemoryCounts> {
    let mut counts = MemoryCounts::default();
    for memory in store.list(scope)? {
        counts.record(memory.effective_status(now));
    }
    Ok(counts)
}

fn count_all_memories(store: &Store, now: Timestamp) -> Result<MemoryCounts> {
    let mut counts = MemoryCounts::default();
    for memory in store.list_all()? {
        counts.record(memory.effective_status(now));
    }
    Ok(counts)
}

fn render_memory_status(project: MemoryCounts, user: MemoryCounts, dream: &DreamState) -> String {
    let project_total = project.total();
    let project_active = project.active;
    let project_stale = project.stale;
    let project_superseded = project.superseded;
    let project_expired = project.expired;
    let user_total = user.total();
    let user_active = user.active;
    let user_stale = user.stale;
    let user_superseded = user.superseded;
    let user_expired = user.expired;
    let sessions_since_last = dream.sessions_since_last;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());
    formatdoc! {"
        ## Memory Status

        - **Project**: {project_total} total ({project_active} active, {project_stale} stale, {project_superseded} superseded, {project_expired} expired)
        - **User**: {user_total} total ({user_active} active, {user_stale} stale, {user_superseded} superseded, {user_expired} expired)
        - **Dream**: {sessions_since_last} sessions since last consolidation, {consolidated_count} completed (last: {last_consolidated})
        "
    }
}

fn render_memory_list(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "No active memories.\n".to_owned();
    }

    let mut out = String::from("## Active Memories\n\n");
    for memory in memories {
        _ = writeln!(
            out,
            "- `{}` ({}, `{}`): {}",
            memory.slug,
            memory.frontmatter.scope,
            memory.frontmatter.kind,
            memory.frontmatter.description
        );
    }
    out
}

fn render_search_hits(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No memories matched `{query}`.\n");
    }

    let mut out = format!("## Memory Search: `{query}`\n\n");
    for hit in hits {
        _ = writeln!(
            out,
            "- `{}` ({}, `{}`): {}",
            hit.slug, hit.scope, hit.kind, hit.description
        );
    }
    out
}

fn render_verify_report(report: &VerifyReport) -> String {
    let mut out = format!(
        "## Memory Verification\n\nChecked {}, clean {}, drifted {}, skipped {}.\n",
        report.checked, report.clean, report.drifted, report.skipped
    );

    let drifted: Vec<_> = report
        .entries
        .iter()
        .filter(|entry| entry.outcome == VerifyOutcome::Drifted)
        .collect();
    if !drifted.is_empty() {
        out.push('\n');
        for entry in drifted {
            _ = writeln!(
                out,
                "- `{}` ({}): {} drift finding(s)",
                entry.slug,
                entry.scope,
                entry.reasons.len()
            );
        }
    }

    out
}

fn build_dream_status(
    store: &Store,
    config: &PluginRuntimeConfig,
    now: Timestamp,
) -> Result<PluginCommandOutput> {
    let counts = count_all_memories(store, now)?;
    let dream = store.load_dream_state()?;
    let lock_status = check_lock_status(&store.paths().consolidate_lock_file())?;
    let due_reason = is_dream_due(&dream, config, now);
    let readiness = due_reason.as_deref().unwrap_or("not due");
    let active = counts.active;
    let stale = counts.stale;
    let expired = counts.expired;
    let superseded = counts.superseded;
    let sessions_since_last = dream.sessions_since_last;
    let auto_dream_sessions = config.auto_dream_sessions;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());

    let content = formatdoc! {"
        ## Dream Status

        - **Readiness**: {readiness}
        - **Lock**: {lock_status}
        - **Memories**: {active} active, {stale} stale, {expired} expired, {superseded} superseded
        - **Sessions since last**: {sessions_since_last} / {auto_dream_sessions}
        - **Last consolidated**: {last_consolidated} (total runs: {consolidated_count})
        "
    };

    Ok(PluginCommandOutput {
        content,
        description: Some(format!("Dream status: {readiness}")),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn check_lock_status(lock_path: &Path) -> Result<&'static str> {
    if !lock_path.exists() {
        return Ok("unlocked");
    }
    match ConsolidateLock::try_acquire(lock_path) {
        Ok(lock) => {
            drop(lock);
            Ok("unlocked")
        }
        Err(Error::LockContended(_)) => Ok("locked"),
        Err(err) => Err(err),
    }
}

fn build_consolidation_prompt(memories: &[Memory], dream: &DreamState, now: Timestamp) -> String {
    let mut counts = MemoryCounts::default();
    let mut inventory = String::new();
    for memory in memories {
        let status = memory.effective_status(now);
        counts.record(status);
        _ = writeln!(
            inventory,
            "- `{}` ({}, `{}`, `{}`): {}",
            memory.slug,
            memory.frontmatter.scope,
            memory.frontmatter.kind,
            status,
            memory.frontmatter.description
        );
    }
    if inventory.is_empty() {
        inventory.push_str("- (no memories recorded)\n");
    }

    let active = counts.active;
    let stale = counts.stale;
    let expired = counts.expired;
    let superseded = counts.superseded;
    let sessions_since_last = dream.sessions_since_last;
    formatdoc! {"
        Consolidate this memory store.

        Goals:
        1. Shrink and deduplicate overlapping memories by merging duplicates into single crisp entries.
        2. Supersede outdated entries and prune stale or expired notes.
        3. Keep `MEMORY.md` well under {MAX_MEMORY_MD_LINES} lines and {MAX_MEMORY_MD_BYTES} bytes.

        Current counts: {active} active, {stale} stale, {expired} expired, {superseded} superseded (sessions since last dream: {sessions_since_last}).

        Memory inventory:
        {inventory}
        Respond with a concise Markdown summary of recommended merges, supersessions, and prunes.
        "
    }
}

fn is_dream_due(
    state: &DreamState,
    config: &PluginRuntimeConfig,
    now: Timestamp,
) -> Option<String> {
    if config.auto_dream_sessions > 0 && state.sessions_since_last >= config.auto_dream_sessions {
        return Some(format!(
            "{} sessions since last consolidation (threshold: {})",
            state.sessions_since_last, config.auto_dream_sessions
        ));
    }

    if config.auto_dream_hours > 0
        && let Some(last) = state.last_consolidated_at
    {
        let elapsed_secs = now.as_second().saturating_sub(last.as_second());
        let threshold_secs = i64::try_from(config.auto_dream_hours)
            .unwrap_or(i64::MAX)
            .saturating_mul(3600);
        if elapsed_secs >= threshold_secs {
            let elapsed_hours = elapsed_secs / 3600;
            return Some(format!(
                "{elapsed_hours}h since last consolidation (threshold: {}h)",
                config.auto_dream_hours
            ));
        }
    }

    None
}

fn format_memory_count(count: usize, label: &str) -> String {
    let noun = if count == 1 { "memory" } else { "memories" };
    format!("{count} {label} {noun}")
}

fn split_first_word(input: &str) -> (&str, &str) {
    let trimmed = input.trim();
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{self, BufReader, Cursor, Read, Write};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;

    use indoc::indoc;
    use tempfile::TempDir;

    use super::*;
    use crate::jsonrpc;
    use crate::model::{MemoryKind, NewMemory};
    use crate::test_support::test_env;

    struct ChannelReader {
        rx: Receiver<Vec<u8>>,
        buf: Vec<u8>,
        pos: usize,
    }

    impl ChannelReader {
        fn new(rx: Receiver<Vec<u8>>) -> Self {
            Self {
                rx,
                buf: Vec::new(),
                pos: 0,
            }
        }
    }

    impl Read for ChannelReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while self.pos >= self.buf.len() {
                match self.rx.recv() {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.pos = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let available = &self.buf[self.pos..];
            let count = available.len().min(out.len());
            out[..count].copy_from_slice(&available[..count]);
            self.pos += count;
            Ok(count)
        }
    }

    struct ChannelWriter {
        tx: Sender<Vec<u8>>,
    }

    impl Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx
                .send(buf.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "channel closed"))?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct MockHost {
        to_plugin: Sender<Vec<u8>>,
        from_plugin: BufReader<ChannelReader>,
        handle: Option<thread::JoinHandle<io::Result<()>>>,
    }

    impl MockHost {
        fn spawn(cwd: PathBuf, env: PathEnv) -> Self {
            let (to_plugin_tx, to_plugin_rx) = mpsc::channel();
            let (from_plugin_tx, from_plugin_rx) = mpsc::channel();

            let handle = thread::spawn(move || {
                let reader = BufReader::new(ChannelReader::new(to_plugin_rx));
                let writer = ChannelWriter { tx: from_plugin_tx };
                serve(reader, writer, &cwd, &env)
            });

            Self {
                to_plugin: to_plugin_tx,
                from_plugin: BufReader::new(ChannelReader::new(from_plugin_rx)),
                handle: Some(handle),
            }
        }

        fn send_json(&self, value: &Value) {
            let mut line = serde_json::to_string(value).unwrap();
            line.push('\n');
            self.to_plugin.send(line.into_bytes()).unwrap();
        }

        fn recv_json(&mut self) -> Value {
            let line = read_line(&mut self.from_plugin)
                .unwrap()
                .expect("plugin should emit a JSON line");
            serde_json::from_str(&line).unwrap()
        }

        fn finish(mut self) {
            drop(self.to_plugin);
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap().unwrap();
            }
        }
    }

    fn run_oneway(temp: &TempDir, input: &str) -> Vec<Response> {
        let env = test_env(temp);
        let mut out = Vec::new();
        serve(Cursor::new(input.as_bytes()), &mut out, temp.path(), &env).unwrap();

        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn seed_memory(temp: &TempDir, scope: MemoryScope, name: &str, description: &str) -> Store {
        let env = test_env(temp);
        let paths = StorePaths::resolve(temp.path(), &env).unwrap();
        let store = Store::open(paths).unwrap();
        store
            .create(NewMemory {
                slug: None,
                name: name.to_owned(),
                description: description.to_owned(),
                kind: MemoryKind::Semantic,
                scope,
                body: format!("Body for {name}.\n"),
                ttl: None,
                tags: vec!["test".to_owned()],
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
        store
    }

    #[test]
    fn initialize_returns_manifest_rejects_bad_protocol_version_and_shutdown_exits() {
        let temp = TempDir::new().unwrap();
        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":3,"auto_dream_hours":12}}}
            {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":2}}
            {"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocol_version":1,"config":{"dream_profile":"fast","dream_model":"gpt-5"}}}
            {"jsonrpc":"2.0","method":"notifications/ignored"}
            {"jsonrpc":"2.0","id":4,"method":"unknown/method"}
            {"jsonrpc":"2.0","id":5,"method":"shutdown"}
            {"jsonrpc":"2.0","id":6,"method":"prompt/sections"}
            "#
        };

        let responses = run_oneway(&temp, input);

        assert_eq!(responses.len(), 5);
        let manifest = responses[0].result.as_ref().unwrap();
        assert_eq!(manifest["name"], "agent-memory");
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(manifest["tools"].as_array().unwrap().len(), 7);
        assert!(manifest["tools"][0].get("input_schema").is_some());
        assert_eq!(manifest["commands"].as_array().unwrap().len(), 2);
        assert_eq!(manifest["hooks"][0]["event"], "SessionStart");
        assert_eq!(manifest["hooks"][0]["on_error"], "allow");
        assert_eq!(manifest["hooks"][1]["event"], "SessionEnd");

        assert_eq!(
            responses[1].error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            responses[2].error.as_ref().unwrap().code,
            jsonrpc::INVALID_PARAMS
        );
        assert_eq!(
            responses[3].error.as_ref().unwrap().code,
            jsonrpc::METHOD_NOT_FOUND
        );
        assert_eq!(responses[4].result, Some(json!({})));
    }

    #[test]
    fn prompt_sections_enforces_untrusted_isolation_and_renders_trusted_indexes() {
        let temp = TempDir::new().unwrap();
        seed_memory(
            &temp,
            MemoryScope::Project,
            "Project Secret",
            "Only for trusted workspaces",
        );

        let untrusted_without_user = run_oneway(
            &temp,
            r#"{"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"trusted":false}}"#,
        );
        assert_eq!(
            untrusted_without_user[0].result,
            Some(json!({ "sections": [] }))
        );

        seed_memory(
            &temp,
            MemoryScope::User,
            "User Preference",
            "Global style preference",
        );

        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"trusted":false}}
            {"jsonrpc":"2.0","id":2,"method":"prompt/sections","params":{"trusted":true}}
            {"jsonrpc":"2.0","id":3,"method":"prompt/sections"}
            "#
        };

        let responses = run_oneway(&temp, input);

        let untrusted_content = responses[0].result.as_ref().unwrap()["sections"][0]["content"]
            .as_str()
            .unwrap();
        assert!(untrusted_content.contains("User Preference"));
        assert!(!untrusted_content.contains("Project Secret"));

        for response in &responses[1..] {
            let section = &response.result.as_ref().unwrap()["sections"][0];
            assert_eq!(section["name"], "memory");
            let content = section["content"].as_str().unwrap();
            assert!(content.contains("Project Secret"));
            assert!(content.contains("User Preference"));
            assert!(content.contains("memory_search"));
        }
    }

    #[test]
    fn tool_call_forwards_cwd_override_and_omits_false_is_error() {
        let default_temp = TempDir::new().unwrap();
        let override_temp = TempDir::new().unwrap();
        let env = PathEnv {
            home: Some(default_temp.path().join("home")),
            xdg_data_home: Some(default_temp.path().join("data")),
            xdg_cache_home: Some(default_temp.path().join("cache")),
            xdg_config_home: Some(default_temp.path().join("config")),
            agent_memory_dir: None,
            agent_memory_cache_dir: None,
        };
        let write_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tool/call",
            "params": {
                "name": "memory_write",
                "cwd": override_temp.path(),
                "arguments": {
                    "name": "Cwd Note",
                    "description": "Stored under override cwd",
                    "body": "Scoped to override workspace.\n"
                }
            }
        });
        let read_default = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tool/call",
            "params": {
                "name": "memory_read",
                "arguments": { "slug": "cwd-note" }
            }
        });
        let read_override = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tool/call",
            "params": {
                "name": "memory_read",
                "cwd": override_temp.path(),
                "arguments": { "slug": "cwd-note" }
            }
        });
        let input = format!("{write_req}\n{read_default}\n{read_override}\n");

        let mut out = Vec::new();
        serve(
            Cursor::new(input.as_bytes()),
            &mut out,
            default_temp.path(),
            &env,
        )
        .unwrap();

        let responses: Vec<Response> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            responses[0]
                .result
                .as_ref()
                .unwrap()
                .get("is_error")
                .is_none()
        );
        assert_eq!(responses[1].result.as_ref().unwrap()["is_error"], true);
        assert!(
            responses[2].result.as_ref().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("Scoped to override workspace.")
        );
    }

    #[test]
    fn memory_command_dispatches_status_list_search_and_verify() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("present.rs"), "pub fn alpha() {}\n").unwrap();
        let store = seed_memory(
            &temp,
            MemoryScope::Project,
            "Alpha Guide",
            "Describes alpha",
        );
        store
            .create(NewMemory {
                slug: None,
                name: "Missing Target".to_owned(),
                description: "Points to missing path".to_owned(),
                kind: MemoryKind::Reference,
                scope: MemoryScope::Project,
                body: "Missing file reference.\n".to_owned(),
                ttl: None,
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: vec!["does-not-exist.rs".to_owned()],
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();

        let input = indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}
            {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"memory","args":"list"}}
            {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"memory","args":"search Alpha"}}
            {"jsonrpc":"2.0","id":4,"method":"command/invoke","params":{"name":"memory","args":"verify"}}
            {"jsonrpc":"2.0","id":5,"method":"command/invoke","params":{"name":"memory","args":"bogus"}}
            "#
        };

        let responses = run_oneway(&temp, input);

        assert_eq!(responses[0].result.as_ref().unwrap()["mode"], "markdown");
        assert!(
            responses[0].result.as_ref().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("**Project**: 2 total")
        );
        assert!(
            responses[1].result.as_ref().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("alpha-guide")
        );
        assert!(
            responses[2].result.as_ref().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("alpha-guide")
        );
        assert!(
            responses[3].result.as_ref().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("drifted 1")
        );
        assert_eq!(responses[4].result.as_ref().unwrap()["mode"], "system");
    }

    #[test]
    fn dream_command_runs_via_host_complete_and_queues_interleaved_requests() {
        let temp = TempDir::new().unwrap();
        let store = seed_memory(
            &temp,
            MemoryScope::Project,
            "Build Flow",
            "Run hooks before commit",
        );
        store
            .save_dream_state(&DreamState {
                sessions_since_last: 6,
                ..DreamState::default()
            })
            .unwrap();

        let mut host = MockHost::spawn(temp.path().to_path_buf(), test_env(&temp));
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocol_version": 1,
                "config": {
                    "auto_dream_sessions": 5,
                    "dream_profile": "fast",
                    "dream_max_tokens": 512
                }
            }
        }));
        assert_eq!(host.recv_json()["id"], 1);

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "command/invoke",
            "params": { "name": "dream", "args": "status" }
        }));
        let status_reply = host.recv_json();
        assert_eq!(status_reply["result"]["mode"], "markdown");
        assert!(
            status_reply["result"]["content"]
                .as_str()
                .unwrap()
                .contains("6 sessions since last consolidation")
        );

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "command/invoke",
            "params": { "name": "dream", "args": "run" }
        }));
        let complete_req = host.recv_json();
        assert_eq!(complete_req["method"], "host/complete");
        assert_eq!(complete_req["id"], "agent-memory-1");
        assert_eq!(complete_req["params"]["profile"], "fast");
        assert_eq!(complete_req["params"]["max_tokens"], 512);
        assert!(
            complete_req["params"]["prompt"]
                .as_str()
                .unwrap()
                .contains("build-flow")
        );

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress"
        }));
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "prompt/sections",
            "params": { "trusted": true }
        }));
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": complete_req["id"],
            "result": { "content": "## Consolidated\n\nMerged duplicates.\n" }
        }));

        let dream_reply = host.recv_json();
        assert_eq!(dream_reply["id"], 3);
        assert_eq!(dream_reply["result"]["mode"], "markdown");
        assert!(
            dream_reply["result"]["content"]
                .as_str()
                .unwrap()
                .contains("Merged duplicates.")
        );

        let queued_prompt_reply = host.recv_json();
        assert_eq!(queued_prompt_reply["id"], 4);
        assert_eq!(
            queued_prompt_reply["result"]["sections"][0]["name"],
            "memory"
        );

        let updated_state = store.load_dream_state().unwrap();
        assert_eq!(updated_state.sessions_since_last, 0);
        assert_eq!(updated_state.consolidated_count, 1);
        assert!(updated_state.last_consolidated_at.is_some());

        host.send_json(&json!({ "jsonrpc": "2.0", "id": 5, "method": "shutdown" }));
        assert_eq!(host.recv_json()["result"], json!({}));
        host.finish();
    }

    #[test]
    fn dream_command_handles_lock_contention_and_unsupported_host_complete() {
        let temp = TempDir::new().unwrap();
        let store = seed_memory(
            &temp,
            MemoryScope::Project,
            "Build Flow",
            "Run hooks before commit",
        );

        let mut host = MockHost::spawn(temp.path().to_path_buf(), test_env(&temp));
        let held_lock = store.try_lock_consolidate().unwrap();
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "command/invoke",
            "params": { "name": "dream", "args": "run" }
        }));
        let contended_reply = host.recv_json();
        assert_eq!(contended_reply["id"], 1);
        assert_eq!(contended_reply["result"]["mode"], "system");
        assert!(
            contended_reply["result"]["content"]
                .as_str()
                .unwrap()
                .contains("already running")
        );
        drop(held_lock);

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "command/invoke",
            "params": { "name": "dream", "args": "run" }
        }));
        let unsupported_req = host.recv_json();
        assert_eq!(unsupported_req["method"], "host/complete");
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": unsupported_req["id"],
            "error": { "code": METHOD_NOT_FOUND, "message": "method not found" }
        }));
        let unsupported_reply = host.recv_json();
        assert_eq!(unsupported_reply["id"], 2);
        assert_eq!(unsupported_reply["result"]["mode"], "system");

        host.send_json(&json!({ "jsonrpc": "2.0", "id": 3, "method": "shutdown" }));
        assert_eq!(host.recv_json()["result"], json!({}));
        host.finish();
    }

    #[test]
    fn hooks_emit_hints_return_camel_case_context_and_increment_dream_sessions() {
        let temp = TempDir::new().unwrap();
        let store = seed_memory(
            &temp,
            MemoryScope::Project,
            "Stale Note",
            "Will be marked stale",
        );
        store
            .invalidate(MemoryScope::Project, "stale-note", MemoryStatus::Stale)
            .unwrap();

        let mut host = MockHost::spawn(temp.path().to_path_buf(), test_env(&temp));
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocol_version": 1,
                "config": { "auto_dream_sessions": 1 }
            }
        }));
        assert_eq!(host.recv_json()["id"], 1);

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "hook/invoke",
            "params": { "event": "SessionStart", "cwd": temp.path() }
        }));
        let start_hint = host.recv_json();
        assert_eq!(start_hint["method"], "host/emit_hint");
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": start_hint["id"],
            "error": { "code": METHOD_NOT_FOUND, "message": "unsupported" }
        }));

        let start_reply = host.recv_json();
        assert_eq!(start_reply["id"], 2);
        let additional_context = start_reply["result"]["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(additional_context.contains("1 stale memory."));

        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "hook/invoke",
            "params": { "event": "SessionEnd", "cwd": temp.path() }
        }));
        let end_hint = host.recv_json();
        assert_eq!(end_hint["method"], "host/emit_hint");
        host.send_json(&json!({
            "jsonrpc": "2.0",
            "id": end_hint["id"],
            "result": {}
        }));

        let end_reply = host.recv_json();
        assert_eq!(end_reply["id"], 3);
        assert_eq!(end_reply["result"], json!({}));
        assert_eq!(store.load_dream_state().unwrap().sessions_since_last, 1);

        host.send_json(&json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }));
        assert_eq!(host.recv_json()["result"], json!({}));
        host.finish();
    }

    #[test]
    fn session_start_returns_empty_result_without_hint_on_clean_store() {
        let temp = TempDir::new().unwrap();
        seed_memory(
            &temp,
            MemoryScope::Project,
            "Fresh Note",
            "Active and clean",
        );
        let input =
            r#"{"jsonrpc":"2.0","id":1,"method":"hook/invoke","params":{"event":"SessionStart"}}"#;

        let responses = run_oneway(&temp, input);

        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].id, json!(1));
        assert_eq!(responses[0].result, Some(json!({})));
    }

    #[test]
    fn is_dream_due_evaluates_hours_threshold_and_disabled_thresholds() {
        let last: Timestamp = "2026-03-10T00:00:00Z".parse().unwrap();
        let before_due: Timestamp = "2026-03-10T23:59:59Z".parse().unwrap();
        let at_due: Timestamp = "2026-03-11T00:00:00Z".parse().unwrap();
        let state = DreamState {
            last_consolidated_at: Some(last),
            sessions_since_last: 2,
            ..DreamState::default()
        };
        let default_cfg = PluginRuntimeConfig::default();
        let disabled_cfg = PluginRuntimeConfig {
            auto_dream_sessions: 0,
            auto_dream_hours: 0,
            ..PluginRuntimeConfig::default()
        };

        assert!(is_dream_due(&state, &default_cfg, before_due).is_none());
        let due_reason = is_dream_due(&state, &default_cfg, at_due).unwrap();
        assert!(due_reason.contains("24h since last consolidation"));
        assert!(is_dream_due(&state, &disabled_cfg, at_due).is_none());
    }
}
