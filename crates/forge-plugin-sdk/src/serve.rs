use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use forge_plugin_api::{SEAM, codes, methods};
use serde_json::{Value, json};

use crate::{Cx, InvokeTarget, Plugin, ToolInfo};

pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_PROTOCOL: &str = "2025-03-26";
const INVALID_PARAMS: i64 = -32602;
const PARSE_ERROR: i64 = -32700;
const PLUGIN_ERROR: i64 = -32000;

pub(crate) struct Outbox {
    writer: Mutex<Box<dyn Write + Send>>,
    next: AtomicU64,
}

impl Outbox {
    fn new(writer: Box<dyn Write + Send>) -> Self {
        Self {
            writer: Mutex::new(writer),
            next: AtomicU64::new(1),
        }
    }

    fn send(&self, message: &Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
        line.push(b'\n');
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer.write_all(&line)?;
        writer.flush()
    }

    pub(crate) fn request(&self, method: &str, params: Value) -> io::Result<()> {
        let id = format!("p{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
    }
}

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }
}

enum Flow {
    Silent,
    Reply(Result<Value, RpcError>),
    Stop(Value),
}

pub fn serve<P, R, W>(mut plugin: P, mut reader: R, writer: W) -> io::Result<()>
where
    P: Plugin,
    R: BufRead,
    W: Write + Send + 'static,
{
    let out = Arc::new(Outbox::new(Box::new(writer)));
    let mut cx = Cx::linked(Arc::clone(&out));
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.len() > MAX_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a line from Forge was longer than 8 MiB",
            ));
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            out.send(&error_reply(
                &Value::Null,
                &RpcError::new(PARSE_ERROR, "the line is not JSON"),
            ))?;
            continue;
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match dispatch(&mut plugin, &mut cx, method, &params) {
            Flow::Silent => {}
            Flow::Reply(result) => {
                if let Some(id) = id {
                    out.send(&match result {
                        Ok(value) => ok_reply(&id, value),
                        Err(error) => error_reply(&id, &error),
                    })?;
                }
            }
            Flow::Stop(value) => {
                if let Some(id) = id {
                    out.send(&ok_reply(&id, value))?;
                }
                return Ok(());
            }
        }
    }
}

fn ok_reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_reply(id: &Value, error: &RpcError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": error.code, "message": error.message}})
}

fn dispatch<P: Plugin>(plugin: &mut P, cx: &mut Cx, method: &str, params: &Value) -> Flow {
    match method {
        "initialize" => Flow::Reply(Ok(initialize_result(params))),
        methods::INITIALIZED => Flow::Silent,
        "ping" => Flow::Reply(Ok(json!({}))),
        methods::FORGE_INITIALIZE => {
            if let Some(dir) = params.get("data_dir").and_then(Value::as_str) {
                cx.data_dir = PathBuf::from(dir);
            }
            cx.granted = granted_from(params);
            Flow::Reply(Ok(json!({"seam": SEAM})))
        }
        methods::PERMISSIONS_CHANGED => {
            cx.granted = granted_from(params);
            Flow::Silent
        }
        methods::TOOLS_LIST => Flow::Reply(Ok(json!({
            "tools": plugin.tools().iter().map(tool_json).collect::<Vec<_>>()
        }))),
        methods::TOOLS_CALL => Flow::Reply(tools_call(plugin, cx, params)),
        methods::PANEL_RENDER => Flow::Reply(panel_render(plugin, cx, params)),
        methods::INVOKE => Flow::Reply(invoke(plugin, cx, params)),
        methods::SHUTDOWN => Flow::Stop(json!({})),
        other => Flow::Reply(Err(RpcError::new(
            codes::METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        ))),
    }
}

fn initialize_result(params: &Value) -> Value {
    let protocol = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_PROTOCOL);
    json!({
        "protocolVersion": protocol,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "forge-plugin-sdk", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn granted_from(params: &Value) -> Vec<String> {
    params
        .get("granted")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn tool_json(tool: &ToolInfo) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": {"type": "object", "additionalProperties": true},
    })
}

fn call_cx(cx: &Cx, root: Option<&Value>, read_only: bool) -> Cx {
    let mut call = cx.clone();
    call.project_root = root.and_then(Value::as_str).map(PathBuf::from);
    call.read_only = read_only;
    call
}

fn tools_call<P: Plugin>(plugin: &mut P, cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::params("tools/call needs a tool `name`"))?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let meta = params.get("_meta").and_then(|m| m.get("forge"));
    let read_only = meta
        .and_then(|m| m.get("read_only"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let call = call_cx(cx, meta.and_then(|m| m.get("project_root")), read_only);
    let (text, is_error) = match plugin.call_tool(&call, name, arguments) {
        Ok(text) => (text, false),
        Err(message) => (message, true),
    };
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
}

fn panel_render<P: Plugin>(plugin: &mut P, cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let panel = params
        .get("panel")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::params("forge/panel.render needs a `panel`"))?;
    let call = call_cx(cx, params.get("project_root"), true);
    let view = plugin
        .render_panel(&call, panel)
        .map_err(|message| RpcError::new(PLUGIN_ERROR, message))?;
    serde_json::to_value(view).map_err(|e| RpcError::new(PLUGIN_ERROR, e.to_string()))
}

fn invoke<P: Plugin>(plugin: &mut P, cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    let target = match params.get("target").and_then(Value::as_str) {
        Some("command") => InvokeTarget::Command {
            command: text("command")
                .or_else(|| text("action"))
                .ok_or_else(|| RpcError::params("a command invoke needs a `command`"))?,
        },
        Some("panel_action") => InvokeTarget::PanelAction {
            panel: text("panel")
                .ok_or_else(|| RpcError::params("a panel action needs a `panel`"))?,
            action: text("action")
                .ok_or_else(|| RpcError::params("a panel action needs an `action`"))?,
            item: text("item"),
        },
        _ => {
            return Err(RpcError::params(
                "forge/invoke needs a `target` of `command` or `panel_action`",
            ));
        }
    };
    let call = call_cx(cx, params.get("project_root"), false);
    let result = plugin
        .invoke(&call, target)
        .map_err(|message| RpcError::new(PLUGIN_ERROR, message))?;
    serde_json::to_value(result).map_err(|e| RpcError::new(PLUGIN_ERROR, e.to_string()))
}
