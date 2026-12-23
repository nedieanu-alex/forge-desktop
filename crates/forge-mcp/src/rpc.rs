//! A minimal newline-delimited JSON-RPC 2.0 server for the MCP methods Forge needs.

use std::pin::Pin;
use std::task::Poll;

use forge_core::hydra::HeadCall;
use forge_core::index::{IndexError, IndexReply};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::tools::{self, ToolBackend, ToolError};

/// MCP protocol revisions this server can speak. The methods Forge implements are
/// unchanged across these revisions.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
/// Maximum one input frame. This matches the daemon IPC frame cap.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerConfig {
    pub max_wait_s: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            max_wait_s: tools::DEFAULT_MAX_WAIT_S,
        }
    }
}

/// Serving failed at the transport layer. Protocol failures are answered in band instead.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("stdio: {0}")]
    Io(#[from] std::io::Error),
}

/// Serve MCP over one bidirectional newline-delimited JSON stream until EOF.
pub async fn serve<I, B>(io: I, backend: B, config: ServerConfig) -> Result<(), ServeError>
where
    I: AsyncRead + AsyncWrite + Unpin,
    B: ToolBackend,
{
    let (read, mut write) = tokio::io::split(io);
    let mut lines = BufReader::new(read);
    let mut line = Vec::new();
    let mut running = Vec::new();
    let mut open = true;
    while open || !running.is_empty() {
        tokio::select! {
            biased;
            answer = next_answer(&mut running) => {
                if let Some(response) = answer {
                    write_response(&mut write, &response).await?;
                }
                continue;
            }
            read = lines.read_until(b'\n', &mut line), if open => {
                read?;
            }
        }
        open = line.ends_with(b"\n");
        let frame = std::mem::take(&mut line);
        if frame.len() > MAX_FRAME_BYTES {
            let response = error_response(Value::Null, INVALID_REQUEST, "frame too large");
            write_response(&mut write, &response).await?;
            continue;
        }
        if frame.trim_ascii().is_empty() {
            continue;
        }
        match serde_json::from_slice::<Value>(&frame) {
            Ok(value) => {
                if let Some(id) = cancelled(&value) {
                    for call in running.iter_mut().filter(|call| call.id == *id) {
                        call.cancelled = true;
                    }
                }
                running.push(Running {
                    id: value.get("id").cloned().unwrap_or(Value::Null),
                    cancelled: false,
                    work: Box::pin(handle_frame(value, &backend, config)),
                });
            }
            Err(err) => {
                let response =
                    error_response(Value::Null, PARSE_ERROR, &format!("parse error: {err}"));
                write_response(&mut write, &response).await?;
            }
        }
    }
    write.flush().await?;
    Ok(())
}

struct Running<F> {
    id: Value,
    cancelled: bool,
    work: Pin<Box<F>>,
}

async fn next_answer<F>(running: &mut Vec<Running<F>>) -> Option<Value>
where
    F: Future<Output = Option<Value>>,
{
    std::future::poll_fn(|cx| {
        for at in 0..running.len() {
            if let Poll::Ready(answer) = running[at].work.as_mut().poll(cx) {
                let call = running.remove(at);
                return Poll::Ready(answer.filter(|_| !call.cancelled));
            }
        }
        Poll::Pending
    })
    .await
}

fn cancelled(frame: &Value) -> Option<&Value> {
    (frame.get("method")? == "notifications/cancelled").then_some(())?;
    frame.get("params")?.get("requestId")
}

async fn write_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &Value,
) -> Result<(), ServeError> {
    let mut bytes = serde_json::to_vec(response).unwrap_or_else(|_| b"{}".to_vec());
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

async fn handle_frame<B: ToolBackend>(
    value: Value,
    backend: &B,
    config: ServerConfig,
) -> Option<Value> {
    let object = value.as_object();
    let id_present = object.is_some_and(|object| object.contains_key("id"));
    let id = object
        .and_then(|object| object.get("id"))
        .cloned()
        .unwrap_or(Value::Null);
    let valid = object.is_some_and(|object| {
        object.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && object.get("method").and_then(Value::as_str).is_some()
    });
    if !valid {
        return id_present.then(|| error_response(id, INVALID_REQUEST, "invalid JSON-RPC request"));
    }
    let method = object
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = object
        .and_then(|object| object.get("params"))
        .cloned()
        .unwrap_or(Value::Null);

    if !id_present {
        // Notifications never receive a response. `notifications/initialized` is the
        // only lifecycle notification this server needs; unknown notifications are ignored.
        return None;
    }

    let result = match method {
        "initialize" => initialize_result(params),
        "ping" => Ok(json!({})),
        "tools/list" => match tools::tools_list(backend).await {
            Ok(list) => Ok(list),
            Err(err) => Err((INTERNAL_ERROR, err.message().to_owned())),
        },
        "tools/call" => tool_call_result(params, backend, config).await,
        _ => Err((METHOD_NOT_FOUND, format!("unknown method {method:?}"))),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => error_response(id, code, &message),
    })
}

fn initialize_result(params: Value) -> Result<Value, (i32, String)> {
    let requested = params
        .as_object()
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                INVALID_PARAMS,
                "initialize requires protocolVersion".to_owned(),
            )
        })?;
    let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        LATEST_PROTOCOL_VERSION
    };
    Ok(json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "forge",
            "version": env!("CARGO_PKG_VERSION"),
        }
    }))
}

async fn tool_call_result<B: ToolBackend>(
    params: Value,
    backend: &B,
    config: ServerConfig,
) -> Result<Value, (i32, String)> {
    let Some(object) = params.as_object() else {
        return Err((
            INVALID_PARAMS,
            "tools/call requires an object params".to_owned(),
        ));
    };
    let Some(name) = object.get("name").and_then(Value::as_str) else {
        return Err((INVALID_PARAMS, "tools/call requires a tool name".to_owned()));
    };
    let arguments = object
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if forge_core::hydra::ENTRY_TOOLS.contains(&name) {
        if !backend.entry_tools() {
            return Ok(tool_error(&format!("unknown tool {name:?}")));
        }
        return Ok(crate::entry_tools::call(name, arguments, backend, config.max_wait_s).await);
    }
    if name == forge_core::surface::engine_permission::PERMISSION_TOOL {
        if !backend.scope().allows_build() {
            return Ok(tool_error(&format!("unknown tool {name:?}")));
        }
        return Ok(tool_success(&permission_answer(&arguments, backend).await));
    }
    if name.starts_with("forge_ui_") {
        return Ok(ui_call(name, arguments, backend).await);
    }
    if name.starts_with("browser_") {
        let call = match crate::browser_call_from_tool(name, arguments) {
            Ok(call) => call,
            Err(err) => return Ok(tool_error(err.message())),
        };
        let access = backend.scope().browser_access();
        if !access.allows(&call) {
            return Ok(tool_error(access.refusal()));
        }
        return Ok(match backend.browser(call).await {
            Ok(Ok(reply)) => match crate::browser_reply_value(&reply) {
                Ok(value) => value,
                Err(err) => tool_error(err.message()),
            },
            Ok(Err(err)) => tool_error(&err.to_string()),
            Err(err) => tool_error(err.message()),
        });
    }
    let explore_tool = backend.explore_tool();
    if name == explore_tool.name {
        let call = match tools::explore_call_from_tool(name, &explore_tool, arguments) {
            Ok(call) => call,
            Err(err) => return Ok(tool_error(err.message())),
        };
        return Ok(match backend.index(call).await {
            Ok(Ok(IndexReply::Explored { explored })) => {
                tool_success(&tools::explore_text(&explored))
            }
            Ok(Ok(_)) => tool_error("index service answered Explore with the wrong reply"),
            Ok(Err(IndexError::Building)) => tool_success(tools::INDEX_BUILDING),
            Ok(Err(err)) => tool_error(&tools::index_error_text(&err)),
            Err(err) => tool_error(err.message()),
        });
    }
    if !backend.scope().allows_heads() {
        return Ok(tool_error(&format!("unknown tool {name:?}")));
    }
    let call = match tools::head_call_from_tool(name, arguments, config.max_wait_s) {
        Ok(call) => call,
        Err(err) => return Ok(tool_error(err.message())),
    };
    match forward(call, backend).await {
        Ok(text) => Ok(tool_success(&text)),
        Err(err) => Ok(tool_error(err.message())),
    }
}

pub async fn permission_answer<B: ToolBackend>(arguments: &Value, backend: &B) -> String {
    use forge_core::surface::engine_permission::{self as permission, PermissionVerdict};
    let ask = match permission::parse_ask(arguments) {
        Ok(ask) => ask,
        Err(why) => {
            return PermissionVerdict::deny(format!(
                "Forge could not read this permission request ({why}), so it was denied."
            ))
            .answer_text();
        }
    };
    let verdict = match backend.permission(ask.clone()).await {
        Ok(PermissionVerdict::Allow { updated_input })
            if ask.tool_name == permission::QUESTION_TOOL =>
        {
            PermissionVerdict::answered(&ask, &updated_input["answers"])
        }
        Ok(PermissionVerdict::Allow { .. }) => PermissionVerdict::allow(&ask),
        Ok(denied) => denied,
        Err(err) => permission::failed(&ask, err.message()),
    };
    verdict.answer_text()
}

async fn ui_call<B: ToolBackend>(name: &str, arguments: Value, backend: &B) -> Value {
    let access = backend.scope().ui_access();
    if !access.tool_names().contains(&name) {
        return tool_error(&format!("unknown tool {name:?}"));
    }
    let request = match crate::ui_request_from_tool(name, arguments) {
        Ok(request) => request,
        Err(err) => return tool_error(err.message()),
    };
    if let Err(err) = request.validate() {
        return crate::ui_error_value(&err);
    }
    if !forge_core::ui_drive::ui_allows(access, &request) {
        return tool_error("ui access does not permit this call");
    }
    let step = crate::ui_tools::ui_step_text(&request);
    match backend.ui(request).await {
        Ok(Ok(reply)) => crate::ui_reply_value(&step, &reply),
        Ok(Err(err)) => crate::ui_error_value(&err),
        Err(err) => tool_error(err.message()),
    }
}

async fn forward<B: ToolBackend>(call: HeadCall, backend: &B) -> Result<String, ToolError> {
    let reply = backend.heads(call).await?;
    tools::reply_text(&reply)
}

pub(crate) fn tool_success(text: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false,
    })
}

pub(crate) fn tool_error(message: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": message}],
        "isError": true,
    })
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}
