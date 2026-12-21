//! Wire DTOs for the stdio `ox-protocol` v1 plugin server.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::ToolSpec;

#[derive(Debug, Default, Deserialize)]
pub(super) struct InitializeParams {
    pub(super) protocol_version: Option<u32>,
    pub(super) config: Option<PluginConfigInput>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PluginConfigInput {
    pub(super) auto_dream_sessions: Option<u64>,
    pub(super) auto_dream_hours: Option<u64>,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginManifest {
    pub(super) name: &'static str,
    pub(super) version: &'static str,
    pub(super) protocol_version: u32,
    pub(super) tools: Vec<ToolSpec>,
    pub(super) commands: Vec<PluginCommand>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) hooks: Vec<PluginHookSubscription>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PromptSectionsParams {
    pub(super) cwd: Option<PathBuf>,
    pub(super) trusted: Option<bool>,
}

#[derive(Debug, Serialize)]
pub(super) struct PromptSectionsResult {
    pub(super) sections: Vec<PromptSection>,
}

#[derive(Debug, Serialize)]
pub(super) struct PromptSection {
    pub(super) name: &'static str,
    pub(super) content: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct ToolCallParams {
    pub(super) name: String,
    pub(super) arguments: Option<Value>,
    pub(super) cwd: Option<PathBuf>,
    pub(super) trusted: Option<bool>,
}

#[derive(Debug, Serialize)]
pub(super) struct ToolCallResult {
    pub(super) content: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) display: Option<Value>,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginCommand {
    pub(super) name: &'static str,
    pub(super) description: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) arguments: Vec<PluginCommandArg>,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginCommandArg {
    pub(super) name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) required: bool,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PluginCommandContext {
    pub(super) cwd: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CommandInvokeParams {
    pub(super) name: String,
    pub(super) args: Option<String>,
    pub(super) context: Option<PluginCommandContext>,
    pub(super) trusted: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PluginCommandOutputMode {
    Markdown,
    Prompt,
    System,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginCommandOutput {
    pub(super) content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    pub(super) mode: PluginCommandOutputMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum HookEvent {
    SessionStart,
    SessionEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HookErrorPolicy {
    Allow,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginHookSubscription {
    pub(super) event: HookEvent,
    pub(super) on_error: HookErrorPolicy,
}

#[derive(Debug, Deserialize)]
pub(super) struct HookInvokeParams {
    pub(super) event: String,
    pub(super) cwd: Option<PathBuf>,
    pub(super) trusted: Option<bool>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginHookResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) hook_specific_output: Option<HookSpecificOutput>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HookSpecificOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) additional_context: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct PluginHint {
    pub(super) id: String,
    pub(super) text: String,
    pub(super) priority: i32,
}
