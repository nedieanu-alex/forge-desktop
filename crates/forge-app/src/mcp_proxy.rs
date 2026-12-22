use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::Context as _;
use forge_core::hydra::McpCap;
use forge_core::ipc_m8::{McpCall, McpLaunchSpec, McpName, McpReply};
use forge_daemon::client::Client;
use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;
use forge_paths::os::{ContainedChild, ProcessSpec, spawn_in_process_tree};
use forge_paths::project::ProjectDirs;
use serde_json::{Value, json};

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const KILL_GRACE: Duration = Duration::from_secs(2);
const SCRUB_MIN_CHARS: usize = 8;
const SECRET_MARK: &str = "<secret>";
const TOOL_SHOWN_CHARS: usize = 64;

pub fn run_mcp_proxy(data: &DataDir, cap: &str, server: &str) -> anyhow::Result<ExitCode> {
    let cap = McpCap::try_from(cap).context("invalid --cap")?;
    let name =
        McpName::try_from(server).map_err(|err| anyhow::anyhow!("invalid --server: {err}"))?;
    let spec = fetch(data, &name, cap)?;
    let filter = Arc::new(Filter::new(spec.tools.iter().cloned()));
    let secrets = secrets_of(&spec);
    let dirs = ProjectDirs::open(&spec.cwd).context("cannot open the project folder")?;
    let fence = ProcessFence::for_project(&dirs).context("cannot set up the project fence")?;
    let mut child = spawn_in_process_tree(&child_spec(&fence, &spec))
        .with_context(|| format!("cannot start MCP server `{}`", name.as_str()))?;
    drop(spec);
    let ended = relay(&mut child, filter, secrets);
    let _ = child.terminate_tree(KILL_GRACE);
    match ended? {
        Ended::Engine => Ok(ExitCode::SUCCESS),
        Ended::Server => {
            eprintln!("forge: MCP server `{}` exited", name.as_str());
            Ok(ExitCode::FAILURE)
        }
    }
}

fn fetch(data: &DataDir, name: &McpName, cap: McpCap) -> anyhow::Result<McpLaunchSpec> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    runtime.block_on(async {
        let client = Client::connect(data, "forge-mcp-proxy")
            .await
            .context("cannot connect to the Forge daemon")?;
        let refused = |why: &dyn std::fmt::Display| {
            anyhow::anyhow!(
                "the daemon did not start MCP server `{}`: {why}",
                name.as_str()
            )
        };
        let call = McpCall::Launch {
            name: name.clone(),
            cap,
        };
        match client.mcp(call).await {
            Ok(McpReply::Launch(spec)) => Ok(spec),
            Ok(McpReply::Refused(refusal)) => Err(refused(&refusal)),
            Ok(_) => Err(refused(&"unexpected reply")),
            Err(err) => Err(refused(&err)),
        }
    })
}

fn secrets_of(spec: &McpLaunchSpec) -> Vec<String> {
    spec.env
        .values()
        .filter(|value| value.expose().chars().count() >= SCRUB_MIN_CHARS)
        .map(|value| value.expose().to_owned())
        .collect()
}

pub(crate) fn child_spec(fence: &ProcessFence, spec: &McpLaunchSpec) -> ProcessSpec {
    let mut process = fence.process_spec(&spec.command, &spec.args);
    let fenced = std::mem::take(&mut process.env_overrides);
    process.env_overrides = spec
        .env
        .iter()
        .map(|(key, value)| (OsString::from(key), OsString::from(value.expose())))
        .chain(fenced)
        .collect();
    process.env_removals =
        forge_mcp::client::env_removals(std::env::vars_os().map(|(name, _)| name));
    process
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Engine,
    Server,
}

fn start(name: &str, body: impl FnOnce() + Send + 'static) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(|_| ())
        .with_context(|| format!("cannot start the {name} thread"))
}

fn relay(
    child: &mut ContainedChild,
    filter: Arc<Filter>,
    secrets: Vec<String>,
) -> anyhow::Result<Ended> {
    let server_in = child.take_stdin().context("the MCP server has no stdin")?;
    let server_out = child
        .take_stdout()
        .context("the MCP server has no stdout")?;
    let engine = Arc::new(Mutex::new(std::io::stdout()));
    let (done, ended) = mpsc::channel();
    {
        let filter = Arc::clone(&filter);
        let engine = Arc::clone(&engine);
        let done = done.clone();
        start("forge-proxy-in", move || {
            pump_in(std::io::stdin().lock(), server_in, &filter, &engine);
            let _ = done.send(Ended::Engine);
        })?;
    }
    {
        let done = done.clone();
        start("forge-proxy-out", move || {
            pump_out(BufReader::new(server_out), &filter, &engine);
            let _ = done.send(Ended::Server);
        })?;
    }
    if let Some(server_err) = child.take_stderr() {
        start("forge-proxy-err", move || {
            pump_err(BufReader::new(server_err), &secrets);
        })?;
    }
    drop(done);
    let first = ended.recv().unwrap_or(Ended::Engine);
    if first == Ended::Engine {
        let _ = ended.recv_timeout(KILL_GRACE);
    }
    Ok(first)
}

fn read_frame(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    match reader
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_until(b'\n', &mut line)
    {
        Ok(0) | Err(_) => None,
        Ok(_) if line.len() > MAX_FRAME_BYTES => None,
        Ok(_) => Some(line),
    }
}

fn write_to(out: &Mutex<std::io::Stdout>, bytes: &[u8]) -> bool {
    let mut out = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    out.write_all(bytes).and_then(|()| out.flush()).is_ok()
}

fn pump_in(
    mut engine_in: impl BufRead,
    mut server_in: File,
    filter: &Filter,
    engine: &Mutex<std::io::Stdout>,
) {
    while let Some(line) = read_frame(&mut engine_in) {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let ok = match filter.inbound(&line) {
            Inbound::Forward(bytes) => server_in
                .write_all(&bytes)
                .and_then(|()| server_in.flush())
                .is_ok(),
            Inbound::Answer(bytes) => write_to(engine, &bytes),
            Inbound::Skip => true,
        };
        if !ok {
            return;
        }
    }
}

fn pump_out(mut server_out: impl BufRead, filter: &Filter, engine: &Mutex<std::io::Stdout>) {
    while let Some(line) = read_frame(&mut server_out) {
        if let Some(bytes) = filter.outbound(&line)
            && !write_to(engine, &bytes)
        {
            return;
        }
    }
}

fn pump_err(mut server_err: impl BufRead, secrets: &[String]) {
    while let Some(line) = read_frame(&mut server_err) {
        let text = scrub(&String::from_utf8_lossy(&line), secrets);
        let mut err = std::io::stderr().lock();
        if err.write_all(text.as_bytes()).is_err() {
            return;
        }
    }
}

pub(crate) fn scrub(text: &str, secrets: &[String]) -> String {
    secrets.iter().fold(text.to_owned(), |text, secret| {
        text.replace(secret.as_str(), SECRET_MARK)
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Inbound {
    Forward(Vec<u8>),
    Answer(Vec<u8>),
    Skip,
}

pub(crate) struct Filter {
    allowed: HashSet<String>,
    listing: Mutex<HashSet<String>>,
}

fn frame(message: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(message).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

fn error_frame(id: &Value, code: i64, message: &str) -> Vec<u8> {
    frame(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message},
    }))
}

impl Filter {
    pub(crate) fn new(allowed: impl IntoIterator<Item = String>) -> Self {
        Filter {
            allowed: allowed.into_iter().collect(),
            listing: Mutex::new(HashSet::new()),
        }
    }

    fn listing(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.listing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn inbound(&self, line: &[u8]) -> Inbound {
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            return Inbound::Answer(error_frame(
                &Value::Null,
                -32700,
                "the Forge MCP proxy could not parse this message",
            ));
        };
        let Some(object) = message.as_object() else {
            return Inbound::Answer(error_frame(
                &Value::Null,
                -32600,
                "the Forge MCP proxy does not relay batched messages",
            ));
        };
        let id = object.get("id");
        match object.get("method").and_then(Value::as_str) {
            Some("tools/call") => {
                let tool = message
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !self.allowed.contains(tool) {
                    let shown: String = tool.chars().take(TOOL_SHOWN_CHARS).collect();
                    return match id {
                        Some(id) => Inbound::Answer(error_frame(
                            id,
                            -32602,
                            &format!("tool `{shown}` is not allowed in this turn"),
                        )),
                        None => Inbound::Skip,
                    };
                }
            }
            Some("tools/list") => {
                if let Some(id) = id {
                    self.listing().insert(id.to_string());
                }
            }
            _ => {}
        }
        Inbound::Forward(frame(&message))
    }

    pub(crate) fn outbound(&self, line: &[u8]) -> Option<Vec<u8>> {
        let mut message: Value = serde_json::from_slice(line).ok()?;
        let listed = message.get("method").is_none()
            && message
                .get("id")
                .is_some_and(|id| self.listing().remove(&id.to_string()));
        if !listed {
            let mut bytes = line.to_vec();
            if !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            return Some(bytes);
        }
        if let Some(tools) = message
            .pointer_mut("/result/tools")
            .and_then(Value::as_array_mut)
        {
            tools.retain(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| self.allowed.contains(name))
            });
        }
        Some(frame(&message))
    }
}
