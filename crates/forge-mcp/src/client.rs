use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc as std_mpsc};
use std::time::Duration;

use forge_paths::fence::ProcessFence;
use forge_paths::os::{ContainedChild, spawn_in_process_tree};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout_at};

use crate::rpc::{LATEST_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS};

pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
pub const STDERR_TAIL_BYTES: usize = 16 * 1024;
pub const MAX_PAGES: usize = 50;
pub const MAX_TOOLS: usize = 1000;
pub const MAX_TOOL_NAME_BYTES: usize = 128;
const MAX_MESSAGE_BYTES: usize = 500;
const FRAME_QUEUE: usize = 32;
const FRAME_BUDGET_BYTES: usize = 32 * 1024 * 1024;
const KILL_GRACE: Duration = Duration::from_millis(50);
const CRASH_SETTLE: Duration = Duration::from_millis(500);
const SETTLE_POLL: Duration = Duration::from_millis(10);

pub const BASE_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "windir",
    "ComSpec",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
];

#[derive(Debug, thiserror::Error)]
pub enum McpClientError {
    #[error("cannot start `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("cannot start a helper thread for the MCP server: {0}")]
    Thread(#[source] io::Error),
    #[error("the MCP server did not answer `{method}` within {secs} s and was stopped{}", tail(.stderr))]
    Timeout {
        method: &'static str,
        secs: f64,
        stderr: String,
    },
    #[error("the MCP server stopped ({exit}) before it answered `{method}`{}", tail(.stderr))]
    Crashed {
        method: &'static str,
        exit: String,
        stderr: String,
    },
    #[error("the MCP server sent a reply over {limit} bytes and was stopped")]
    ReplyTooLarge { limit: usize },
    #[error("the MCP server answered `{method}` with error {code}: {message}")]
    Server {
        method: &'static str,
        code: i64,
        message: String,
    },
    #[error("the MCP server broke the protocol on `{method}`: {detail}")]
    Protocol {
        method: &'static str,
        detail: String,
    },
    #[error("the MCP server is not running")]
    NotRunning,
}

fn tail(stderr: &str) -> String {
    if stderr.trim().is_empty() {
        String::new()
    } else {
        format!("; its error output ended with: {}", stderr.trim())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServerCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl fmt::Debug for ServerCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerCommand")
            .field("program", &self.program)
            .field("args", &self.args)
            .field(
                "env",
                &self.env.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub protocol_version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallResult {
    pub content_text: String,
    pub raw: Value,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub read_only: bool,
    pub bytes: usize,
}

enum Frame {
    Line(Vec<u8>),
    TooLarge,
}

struct StderrTail {
    bytes: Mutex<Vec<u8>>,
    done: AtomicBool,
}

impl StderrTail {
    fn push(&self, chunk: &[u8]) {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        bytes.extend_from_slice(chunk);
        if bytes.len() > STDERR_TAIL_BYTES {
            let excess = bytes.len() - STDERR_TAIL_BYTES;
            bytes.drain(..excess);
        }
    }

    fn text(&self) -> String {
        let bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

pub struct McpClient {
    child: ContainedChild,
    writer: Option<std_mpsc::Sender<Vec<u8>>>,
    frames: mpsc::Receiver<Frame>,
    stderr: Arc<StderrTail>,
    next_id: u64,
    timeout: Duration,
    reply_limit: usize,
    stopped: bool,
}

impl fmt::Debug for McpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpClient")
            .field("pid", &self.child.pid())
            .field("stopped", &self.stopped)
            .finish()
    }
}

fn valid_env_name(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    !text.is_empty() && !text.contains(['=', '\0']) && name.to_str().is_some()
}

pub fn env_removals(parent: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    parent
        .into_iter()
        .filter(|name| valid_env_name(name))
        .filter(|name| {
            let text = name.to_string_lossy();
            !BASE_ENV.iter().any(|keep| keep.eq_ignore_ascii_case(&text))
        })
        .collect()
}

pub fn frame_queue(reply_limit: usize) -> usize {
    (FRAME_BUDGET_BYTES / reply_limit.max(1)).clamp(1, FRAME_QUEUE)
}

fn read_frames(file: File, frames: &mpsc::Sender<Frame>, limit: usize) {
    let mut reader = BufReader::new(file);
    loop {
        let mut line = Vec::new();
        let read = (&mut reader)
            .take(limit as u64 + 1)
            .read_until(b'\n', &mut line);
        match read {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.len() > limit && !line.ends_with(b"\n") {
            let _ = frames.blocking_send(Frame::TooLarge);
            return;
        }
        if frames.blocking_send(Frame::Line(line)).is_err() {
            return;
        }
    }
}

fn drain_stderr(mut file: File, tail: &StderrTail) {
    let mut chunk = [0_u8; 4096];
    loop {
        match file.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => tail.push(&chunk[..count]),
        }
    }
    tail.done.store(true, Ordering::Release);
}

fn write_frames(mut file: File, outbox: &std_mpsc::Receiver<Vec<u8>>) {
    for message in outbox {
        if file
            .write_all(&message)
            .and_then(|()| file.flush())
            .is_err()
        {
            return;
        }
    }
}

fn start_thread(name: &str, body: impl FnOnce() + Send + 'static) -> Result<(), McpClientError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(|_| ())
        .map_err(McpClientError::Thread)
}

impl McpClient {
    pub fn spawn(
        fence: &ProcessFence,
        command: &ServerCommand,
        timeout: Duration,
    ) -> Result<Self, McpClientError> {
        Self::spawn_with_reply_limit(fence, command, timeout, MAX_REPLY_BYTES)
    }

    pub fn spawn_with_reply_limit(
        fence: &ProcessFence,
        command: &ServerCommand,
        timeout: Duration,
        reply_limit: usize,
    ) -> Result<Self, McpClientError> {
        let mut spec = fence.process_spec(&command.program, &command.args);
        let fenced = std::mem::take(&mut spec.env_overrides);
        spec.env_overrides = command
            .env
            .iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .chain(fenced)
            .collect();
        spec.env_removals = env_removals(std::env::vars_os().map(|(name, _)| name));
        let mut child = spawn_in_process_tree(&spec).map_err(|source| McpClientError::Spawn {
            program: command.program.clone(),
            source,
        })?;
        let (frame_tx, frames) = mpsc::channel(frame_queue(reply_limit));
        let stderr = Arc::new(StderrTail {
            bytes: Mutex::new(Vec::new()),
            done: AtomicBool::new(false),
        });
        let (writer, outbox) = std_mpsc::channel();
        if let Some(file) = child.take_stdout() {
            start_thread("forge-mcp-stdout", move || {
                read_frames(file, &frame_tx, reply_limit);
            })?;
        }
        if let Some(file) = child.take_stderr() {
            let tail = Arc::clone(&stderr);
            start_thread("forge-mcp-stderr", move || drain_stderr(file, &tail))?;
        } else {
            stderr.done.store(true, Ordering::Release);
        }
        if let Some(file) = child.take_stdin() {
            start_thread("forge-mcp-stdin", move || write_frames(file, &outbox))?;
        }
        Ok(McpClient {
            child,
            writer: Some(writer),
            frames,
            stderr,
            next_id: 1,
            timeout,
            reply_limit,
            stopped: false,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.pid()
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr.text()
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.writer = None;
        let _ = self.child.terminate_tree(KILL_GRACE);
    }

    pub async fn initialize(&mut self) -> Result<ServerInfo, McpClientError> {
        let deadline = Instant::now() + self.timeout;
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": LATEST_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "forge", "version": env!("CARGO_PKG_VERSION")},
                }),
                deadline,
            )
            .await?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("initialize", "no protocolVersion"))?
            .to_owned();
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&protocol_version.as_str()) {
            self.stop();
            return Err(protocol(
                "initialize",
                format!("unsupported protocol version {protocol_version}"),
            ));
        }
        let info = result.get("serverInfo");
        let text = |key: &str| {
            info.and_then(|info| info.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_TOOL_NAME_BYTES)
                .collect::<String>()
        };
        let info = ServerInfo {
            name: text("name"),
            version: text("version"),
            protocol_version,
        };
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(info)
    }

    pub async fn call_tool(
        &mut self,
        name: &str,
        args: Value,
    ) -> Result<ToolCallResult, McpClientError> {
        let deadline = Instant::now() + self.timeout;
        let raw = self
            .request(
                "tools/call",
                json!({"name": name, "arguments": args}),
                deadline,
            )
            .await?;
        let content = raw
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| protocol("tools/call", "the result has no content array"))?;
        let content_text = content
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        let is_error = raw.get("isError").and_then(Value::as_bool) == Some(true);
        Ok(ToolCallResult {
            content_text,
            raw,
            is_error,
        })
    }

    pub async fn list_tools(&mut self) -> Result<Vec<ToolInfo>, McpClientError> {
        let deadline = Instant::now() + self.timeout;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let result = self.request("tools/list", params, deadline).await?;
            let page = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| protocol("tools/list", "no tools array"))?;
            for tool in page {
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty() && name.len() <= MAX_TOOL_NAME_BYTES)
                    .ok_or_else(|| protocol("tools/list", "a tool has no usable name"))?;
                tools.push(ToolInfo {
                    name: name.to_owned(),
                    read_only: tool
                        .get("annotations")
                        .and_then(|annotations| annotations.get("readOnlyHint"))
                        .and_then(Value::as_bool)
                        == Some(true),
                    bytes: tool.to_string().len(),
                });
                if tools.len() > MAX_TOOLS {
                    self.stop();
                    return Err(protocol(
                        "tools/list",
                        format!("more than {MAX_TOOLS} tools"),
                    ));
                }
            }
            let next = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|next| !next.is_empty())
                .map(str::to_owned);
            match next {
                None => return Ok(tools),
                Some(next) if cursor.as_deref() == Some(next.as_str()) => {
                    self.stop();
                    return Err(protocol("tools/list", "the cursor did not advance"));
                }
                Some(next) => cursor = Some(next),
            }
        }
        self.stop();
        Err(protocol(
            "tools/list",
            format!("more than {MAX_PAGES} pages"),
        ))
    }

    fn send(&mut self, message: &Value) -> Result<(), McpClientError> {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        match &self.writer {
            Some(writer) if !self.stopped => {
                let _ = writer.send(line);
                Ok(())
            }
            _ => Err(McpClientError::NotRunning),
        }
    }

    async fn request(
        &mut self,
        method: &'static str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, McpClientError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let frame = match timeout_at(deadline, self.frames.recv()).await {
                Err(_) => return Err(self.timed_out(method).await),
                Ok(None) => return Err(self.crashed(method).await),
                Ok(Some(frame)) => frame,
            };
            let line = match frame {
                Frame::Line(line) => line,
                Frame::TooLarge => {
                    self.stop();
                    return Err(McpClientError::ReplyTooLarge {
                        limit: self.reply_limit,
                    });
                }
            };
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if message.get("method").is_some() {
                self.answer_server_request(&message)?;
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message");
                return Err(McpClientError::Server {
                    method,
                    code,
                    message: text.chars().take(MAX_MESSAGE_BYTES).collect(),
                });
            }
            let Value::Object(mut fields) = message else {
                return Err(protocol(method, "the reply is not an object"));
            };
            return fields
                .remove("result")
                .ok_or_else(|| protocol(method, "the reply has neither result nor error"));
        }
    }

    fn answer_server_request(&mut self, message: &Value) -> Result<(), McpClientError> {
        let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
            return Ok(());
        };
        let reply = if message.get("method").and_then(Value::as_str) == Some("ping") {
            json!({"jsonrpc": "2.0", "id": id, "result": {}})
        } else {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
        };
        self.send(&reply)
    }

    async fn timed_out(&mut self, method: &'static str) -> McpClientError {
        self.stop();
        self.settle_stderr().await;
        McpClientError::Timeout {
            method,
            secs: self.timeout.as_secs_f64(),
            stderr: self.stderr.text(),
        }
    }

    async fn crashed(&mut self, method: &'static str) -> McpClientError {
        let started = Instant::now();
        let mut exit = None;
        while started.elapsed() < CRASH_SETTLE {
            if let Ok(Some(status)) = self.child.try_wait() {
                exit = Some(status);
                break;
            }
            sleep(SETTLE_POLL).await;
        }
        self.settle_stderr().await;
        self.stop();
        let exit = match exit {
            Some(status) => status.code.map_or_else(
                || "ended by a signal".to_owned(),
                |code| format!("exit code {code}"),
            ),
            None => "closed its output".to_owned(),
        };
        McpClientError::Crashed {
            method,
            exit,
            stderr: self.stderr.text(),
        }
    }

    async fn settle_stderr(&self) {
        let started = Instant::now();
        while !self.stderr.done.load(Ordering::Acquire) && started.elapsed() < CRASH_SETTLE {
            sleep(SETTLE_POLL).await;
        }
    }
}

fn protocol(method: &'static str, detail: impl Into<String>) -> McpClientError {
    McpClientError::Protocol {
        method,
        detail: detail.into(),
    }
}
