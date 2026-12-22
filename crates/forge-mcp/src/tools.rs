use std::pin::Pin;

use forge_core::SessionId;
use forge_core::browser::{BrowserCall, BrowserError, BrowserReply};
use forge_core::hydra::{HeadCall, HeadReply, McpScope, WaitHeads};
use forge_core::index::{ExploreTool, IndexCall, IndexError, IndexReply};
use forge_core::surface::engine_permission::{PERMISSION_TOOL, PermissionAsk, PermissionVerdict};
use forge_core::surface::{ActOutcome, DynamicLine, ReadOutcome, SurfaceError, WaitOutcome};
use forge_core::ui_drive::{UiError, UiReply, UiRequest};
use serde::Deserialize;
use serde_json::{Value, json};

const NOT_ON_BACKEND: &str = "forge_find/read/do/wait are not available on this backend";

/// Default `subagent_wait` budget in seconds.
pub const DEFAULT_WAIT_BUDGET_S: u32 = 45;
pub const DEFAULT_MAX_WAIT_S: u32 = 55;

/// A boxed future, so the backend trait stays object safe without an async-trait crate.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The transport-independent daemon boundary used by the MCP server.
pub trait ToolBackend: Send {
    fn scope(&self) -> McpScope;

    fn explore_tool(&self) -> ExploreTool {
        self.scope()
            .index_kind()
            .explore_tool()
            .unwrap_or_else(ExploreTool::index3d)
    }

    fn entry_tools(&self) -> bool {
        true
    }

    fn heads<'a>(&'a self, call: HeadCall) -> BoxFuture<'a, Result<HeadReply, ToolError>>;

    /// Forward one index call. Domain errors stay typed so the adapter can make them actionable.
    fn index<'a>(
        &'a self,
        call: IndexCall,
    ) -> BoxFuture<'a, Result<Result<IndexReply, IndexError>, ToolError>>;

    fn browser<'a>(
        &'a self,
        call: BrowserCall,
    ) -> BoxFuture<'a, Result<Result<BrowserReply, BrowserError>, ToolError>> {
        let _ = call;
        Box::pin(async {
            Err(ToolError::new(
                "browser tools are not available on this backend",
            ))
        })
    }

    fn ui<'a>(
        &'a self,
        request: UiRequest,
    ) -> BoxFuture<'a, Result<Result<UiReply, UiError>, ToolError>> {
        let _ = request;
        Box::pin(async {
            Ok(Err(UiError::Unavailable(
                "forge_ui tools are not available on this backend".into(),
            )))
        })
    }

    fn act<'a>(
        &'a self,
        action: String,
        input: Value,
    ) -> BoxFuture<'a, Result<Result<ActOutcome, SurfaceError>, ToolError>> {
        let _ = (action, input);
        Box::pin(async { Err(ToolError::new(NOT_ON_BACKEND)) })
    }

    fn read<'a>(
        &'a self,
        resource: String,
        params: Value,
    ) -> BoxFuture<'a, Result<Result<ReadOutcome, SurfaceError>, ToolError>> {
        let _ = (resource, params);
        Box::pin(async { Err(ToolError::new(NOT_ON_BACKEND)) })
    }

    fn wait<'a>(
        &'a self,
        topics: Vec<String>,
        session: Option<SessionId>,
        budget_s: u32,
    ) -> BoxFuture<'a, Result<Result<WaitOutcome, SurfaceError>, ToolError>> {
        let _ = (topics, session, budget_s);
        Box::pin(async { Err(ToolError::new(NOT_ON_BACKEND)) })
    }

    fn find_more<'a>(
        &'a self,
        query: Option<String>,
        feature: Option<String>,
    ) -> BoxFuture<'a, Result<Vec<DynamicLine>, ToolError>> {
        let _ = (query, feature);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn permission<'a>(
        &'a self,
        ask: PermissionAsk,
    ) -> BoxFuture<'a, Result<PermissionVerdict, ToolError>> {
        let _ = ask;
        Box::pin(async {
            Err(ToolError::new(
                "permission prompts are not available on this backend",
            ))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    message: String,
}

impl ToolError {
    /// Build an error from text safe to show the lead engine.
    pub fn new(message: impl Into<String>) -> Self {
        ToolError {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Clamp one requested wait budget to the configured per-tool ceiling.
pub fn clamp_wait_budget(requested: Option<u32>, max_wait_s: u32) -> u32 {
    requested.unwrap_or(DEFAULT_WAIT_BUDGET_S).min(max_wait_s)
}

/// Build the `tools/list` result from the turn scope. Hydra role choices still come
/// from the daemon on every call so they cannot drift from the session binding.
pub async fn tools_list<B: ToolBackend>(backend: &B) -> Result<Value, ToolError> {
    let scope = backend.scope();
    let mut tools = Vec::new();
    if scope.allows_heads() {
        let reply = backend.heads(HeadCall::List).await?;
        let HeadReply::Listed(view) = reply else {
            return Err(ToolError::new(
                "head service answered List with the wrong reply",
            ));
        };
        let roles = view
            .pair
            .map(|pair| {
                pair.roles
                    .into_iter()
                    .map(|role| role.id.as_str().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        tools.extend(subagent_tool_schemas(&roles));
    }
    if scope.allows_index() {
        tools.push(explore_tool_schema(&backend.explore_tool()));
    }
    if backend.entry_tools() {
        tools.extend(crate::entry_tools::schemas());
    }
    for tool in &mut tools {
        tool["_meta"] = json!({ "anthropic/alwaysLoad": true });
    }
    for name in scope
        .tool_names()
        .into_iter()
        .filter(|name| name.starts_with("browser_"))
    {
        if let Some(schema) = crate::browser_tools::browser_tool_schema(name) {
            tools.push(schema);
        }
    }
    for name in scope
        .tool_names()
        .into_iter()
        .filter(|name| name.starts_with("forge_ui_"))
    {
        if let Some(schema) = crate::ui_tools::ui_tool_schema(name) {
            tools.push(schema);
        }
    }
    if scope.allows_build() {
        tools.push(permission_tool_schema());
    }
    Ok(json!({ "tools": tools }))
}

fn permission_tool_schema() -> Value {
    json!({
        "name": PERMISSION_TOOL,
        "description": "Claude Code's own permission check; never call it.",
        "inputSchema": {"type": "object"}
    })
}

fn explore_tool_schema(tool: &ExploreTool) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": object_schema(&["query"], json!({
            "query": {"type": "string", "description": "Natural-language code question."}
        }))
    })
}

fn subagent_tool_schemas(roles: &[String]) -> Vec<Value> {
    let role_enum = roles
        .iter()
        .map(|id| Value::String(id.clone()))
        .collect::<Vec<_>>();
    let mut role_schema = json!({
        "type": "string",
        "description": "See forge_read(\"roles\").",
    });
    if !role_enum.is_empty() {
        role_schema["enum"] = Value::Array(role_enum);
    }

    vec![
        json!({
            "name": "subagent_create",
            "description": "Create a subagent and start its first turn. The pair binding chooses its runner and settings.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["role", "brief"],
                "properties": {
                    "role": role_schema,
                    "brief": {"type": "string", "description": "Complete task brief for the subagent."},
                    "name": {"type": "string", "description": "Optional short display name."}
                }
            }
        }),
        json!({
            "name": "subagent_wait",
            "description": "Wait for selected subagents to leave the running state. If it times out, call it again.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "ids": {"type": "array", "items": {"type": "integer"}, "description": "Subagent ids to wait for; omit for all live subagents."},
                    "mode": {"type": "string", "enum": ["any", "all"], "description": "Return after the first settled subagent or after all settle."},
                    "budget_s": {"type": "integer", "minimum": 1, "description": "Maximum seconds to wait; capped by the server."}
                }
            }
        }),
        json!({
            "name": "subagent_send",
            "description": "Send a message to one subagent, resuming it when it is paused or queueing it while running.",
            "inputSchema": object_schema(&["head", "message"], json!({
                "head": {"type": "integer", "description": "Subagent id."},
                "message": {"type": "string", "description": "Message to deliver."}
            }))
        }),
        json!({
            "name": "subagent_list",
            "description": "List this lead's subagents and their current phases.",
            "inputSchema": object_schema(&[], json!({}))
        }),
        json!({
            "name": "subagent_interrupt",
            "description": "Interrupt a running subagent. Its work so far is committed and it can be resumed with send.",
            "inputSchema": object_schema(&["head"], json!({
                "head": {"type": "integer", "description": "Subagent id."}
            }))
        }),
        json!({
            "name": "subagent_close",
            "description": "Close one settled or interrupted subagent. Unmerged work is kept unless discard is true.",
            "inputSchema": object_schema(&["head"], json!({
                "head": {"type": "integer", "description": "Subagent id."},
                "discard": {"type": "boolean", "description": "Delete the unmerged branch instead of keeping it recoverable."}
            }))
        }),
        json!({
            "name": "subagent_merge",
            "description": "Merge one settled subagent's diff into the lead working tree as uncommitted changes.",
            "inputSchema": object_schema(&["head"], json!({
                "head": {"type": "integer", "description": "Subagent id."}
            }))
        }),
    ]
}

pub(crate) fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

/// Convert one MCP `tools/call` payload to the typed head call. Every string is parsed
/// here at the protocol boundary; inside the server only `HeadCall` exists.
pub fn head_call_from_tool(
    name: &str,
    arguments: Value,
    max_wait_s: u32,
) -> Result<HeadCall, ToolError> {
    match name {
        "subagent_create" => {
            let args: CreateArgs = parse_args(arguments)?;
            Ok(HeadCall::Create(forge_core::hydra::CreateHead {
                role: args.role,
                brief: args.brief,
                name: args.name,
            }))
        }
        "subagent_wait" => {
            let args: WaitArgs = parse_args(arguments)?;
            Ok(HeadCall::Wait(WaitHeads {
                ids: args.ids,
                mode: args.mode.unwrap_or(forge_core::hydra::WaitMode::All),
                budget_s: Some(clamp_wait_budget(args.budget_s, max_wait_s)),
            }))
        }
        "subagent_send" => {
            let args: HeadMessageArgs = parse_args(arguments)?;
            Ok(HeadCall::Send {
                head: args.head,
                message: args.message,
            })
        }
        "subagent_list" => {
            let _: EmptyArgs = parse_args(arguments)?;
            Ok(HeadCall::List)
        }
        "subagent_interrupt" => {
            let args: HeadArgs = parse_args(arguments)?;
            Ok(HeadCall::Interrupt { head: args.head })
        }
        "subagent_close" => {
            let args: CloseArgs = parse_args(arguments)?;
            Ok(HeadCall::Close {
                head: args.head,
                discard: args.discard,
            })
        }
        "subagent_merge" => {
            let args: HeadArgs = parse_args(arguments)?;
            Ok(HeadCall::Merge { head: args.head })
        }
        _ => Err(ToolError::new(format!("unknown tool {name:?}"))),
    }
}

pub fn explore_call_from_tool(
    name: &str,
    tool: &ExploreTool,
    arguments: Value,
) -> Result<IndexCall, ToolError> {
    if name != tool.name {
        return Err(ToolError::new(format!("unknown tool {name:?}")));
    }
    let args: ExploreArgs = parse_args(arguments)?;
    Ok(IndexCall::Explore {
        query: args.query,
        project: None,
    })
}

pub fn explore_text(explored: &forge_core::index::Explored) -> String {
    if explored.stale {
        format!("⚠ index updating\n\n{}", explored.text)
    } else {
        explored.text.clone()
    }
}

/// Make an index domain error actionable for an agent.
pub const INDEX_BUILDING: &str =
    "the index is being built; use grep or file reads meanwhile, and call this again later";

pub fn index_error_text(error: &IndexError) -> String {
    match error {
        IndexError::NotInstalled => "there is no code index for this project (it is off, or CodeGraph is picked and not installed). Use search and file reads; the user picks an index in Settings > Code index.".to_owned(),
        IndexError::Building => INDEX_BUILDING.to_owned(),
        other => other.to_string(),
    }
}

pub(crate) fn parse_args<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments)
        .map_err(|err| ToolError::new(format!("invalid tool arguments: {err}")))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    role: forge_core::hydra::RoleId,
    brief: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    ids: Option<Vec<forge_core::hydra::HeadId>>,
    mode: Option<forge_core::hydra::WaitMode>,
    budget_s: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadArgs {
    head: forge_core::hydra::HeadId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadMessageArgs {
    head: forge_core::hydra::HeadId,
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseArgs {
    head: forge_core::hydra::HeadId,
    #[serde(default)]
    discard: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExploreArgs {
    query: forge_core::index::ExploreQuery,
}

/// Render a successful head reply as the text payload lead engines can consume.
pub fn reply_text(reply: &HeadReply) -> Result<String, ToolError> {
    let mut value = serde_json::to_value(reply)
        .map_err(|err| ToolError::new(format!("cannot encode the head reply: {err}")))?;
    if let HeadReply::Waited(wait) = reply
        && wait.timed_out
        && let Value::Object(object) = &mut value
    {
        object.insert(
            "message".to_owned(),
            json!("still running; call subagent_wait again"),
        );
    }
    serde_json::to_string(&value)
        .map_err(|err| ToolError::new(format!("cannot encode the head reply: {err}")))
}
