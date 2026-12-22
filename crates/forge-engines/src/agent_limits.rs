use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use forge_core::acp::AgentId;
use forge_core::engine::{EngineKind, PlanUsage, PlanWindow};
use forge_core::now_ms;
use forge_paths::engine_homes;
use forge_paths::fence::ProcessFence;
use forge_paths::os::{self, ContainedChild, StdioMode};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::backend::BoxFuture;
use crate::error::EngineError;
use crate::plan_usage::PlanUsageReader;
use crate::registry::launch_prefix;
use crate::resolve::ResolvedProgram;
use crate::runner_lines::{BoundedLineReader, LineRead};

pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEVIN_REFRESH_TIMEOUT: Duration = Duration::from_secs(8);
const POLL: Duration = Duration::from_millis(150);
const KILL_GRACE: Duration = Duration::from_millis(500);
const CHUNKS_QUEUED: usize = 64;
const MAX_ANSWER_BYTES: usize = 1024 * 1024;
const MAX_STATUS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_WINDOWS: usize = 6;
const MAX_GROUP_CHARS: usize = 24;

pub const DEVIN_NOT_STARTED: &str =
    "Devin could not be started. Check that it is installed and runs.";
pub const DEVIN_NO_READING: &str =
    "Devin has not saved any plan limits on this computer. Sign in to Devin, then check again.";

pub struct Says {
    pub not_signed_in: &'static str,
    pub timed_out: &'static str,
    pub unreadable: &'static str,
    pub refused: &'static str,
    pub not_started: &'static str,
}

pub const ANTIGRAVITY: Says = Says {
    not_signed_in: "Antigravity is not signed in. Run `agy`, sign in, then check again.",
    timed_out: "Antigravity did not answer in time. Check again in a moment.",
    unreadable: "Antigravity gave an answer Forge could not read. Update Antigravity, then check again.",
    refused: "Antigravity could not read its limits. Check that it is online, then try again.",
    not_started: "Antigravity could not be started. Check that it is installed and runs.",
};

pub const OPENCODE: Says = Says {
    not_signed_in: "OpenCode shows its limits after you sign in to its Console. Run `opencode auth login opencode`, then check again.",
    timed_out: "OpenCode did not answer in time. Check again in a moment.",
    unreadable: "OpenCode gave an answer Forge could not read. Update OpenCode, then check again.",
    refused: "OpenCode could not read its limits. Check that it is online, then try again.",
    not_started: "OpenCode could not be started. Check that it is installed and runs.",
};

pub const GROK: Says = Says {
    not_signed_in: "Grok shows its limits after you sign in. Run `grok login`, then check again.",
    timed_out: "Grok did not answer in time. Check again in a moment.",
    unreadable: "Grok gave an answer Forge could not read. Update Grok, then check again.",
    refused: "Grok could not read its limits. Check that it is online, then try again.",
    not_started: "Grok could not be started. Check that it is installed and runs.",
};

pub const OPENCODE_NO_PLAN: &str = "OpenCode's Console account has no Go plan limits to show.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCli {
    Devin,
    Antigravity,
    Opencode,
    Grok,
}

impl AgentCli {
    pub fn of(agent: &AgentId) -> Option<Self> {
        match agent.as_str() {
            "devin" => Some(AgentCli::Devin),
            "antigravity-acp" => Some(AgentCli::Antigravity),
            "opencode" | "opencode-v2" => Some(AgentCli::Opencode),
            "grok-build" => Some(AgentCli::Grok),
            _ => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            AgentCli::Devin => "devin",
            AgentCli::Antigravity => "agy",
            AgentCli::Opencode => "opencode",
            AgentCli::Grok => "grok",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            AgentCli::Devin => &["acp"],
            AgentCli::Grok => &["agent", "stdio"],
            AgentCli::Antigravity => &["usage", "--json"],
            AgentCli::Opencode => &[
                "api",
                "--standalone",
                "GET",
                "/api/experimental/usage/limits",
            ],
        }
    }
}

pub struct AgentLimits {
    cli: AgentCli,
    agent: AgentId,
    program: ResolvedProgram,
    fence: ProcessFence,
    args: Vec<OsString>,
    timeout: Duration,
    devin_folders: Vec<PathBuf>,
}

impl AgentLimits {
    pub fn new(agent: AgentId, program: ResolvedProgram, fence: ProcessFence) -> Option<Self> {
        let cli = AgentCli::of(&agent)?;
        Some(AgentLimits {
            cli,
            agent,
            program,
            fence,
            args: cli.args().iter().map(OsString::from).collect(),
            timeout: match cli {
                AgentCli::Devin => DEVIN_REFRESH_TIMEOUT,
                _ => ANSWER_TIMEOUT,
            },
            devin_folders: match cli {
                AgentCli::Devin => engine_homes::devin_cache_dirs_unverified_off_windows(),
                _ => Vec::new(),
            },
        })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_args(mut self, args: Vec<OsString>) -> Self {
        self.args = args;
        self
    }

    pub fn with_devin_folders(mut self, folders: Vec<PathBuf>) -> Self {
        self.devin_folders = folders;
        self
    }
}

impl PlanUsageReader for AgentLimits {
    fn engine(&self) -> EngineKind {
        EngineKind::Acp
    }

    fn read<'a>(&'a self) -> BoxFuture<'a, Result<PlanUsage, EngineError>> {
        let (program, prefix) = launch_prefix(&self.program);
        let run = Run {
            program,
            args: prefix.into_iter().chain(self.args.clone()).collect(),
            fence: self.fence.clone(),
            timeout: self.timeout,
        };
        let cli = self.cli;
        let agent = self.agent.clone();
        let folders = self.devin_folders.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let (captured_at_ms, windows) = match cli {
                    AgentCli::Devin => devin(&run, &folders)?,
                    AgentCli::Antigravity => {
                        (now_ms(), antigravity_windows(&run.answer(&ANTIGRAVITY)?)?)
                    }
                    AgentCli::Opencode => (now_ms(), opencode_windows(&run.answer(&OPENCODE)?)?),
                    AgentCli::Grok => (now_ms(), grok_windows(&run.billing()?)?),
                };
                Ok(PlanUsage {
                    engine: EngineKind::Acp,
                    agent: Some(agent),
                    captured_at_ms,
                    windows,
                })
            })
            .await
            .map_err(|_| failed("The limits could not be read. Check again."))?
        })
    }
}

fn failed(why: &str) -> EngineError {
    EngineError::Process(why.to_owned())
}

struct Killed(ContainedChild);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.terminate_tree(KILL_GRACE);
        let _ = self.0.wait();
    }
}

struct Run {
    program: PathBuf,
    args: Vec<OsString>,
    fence: ProcessFence,
    timeout: Duration,
}

impl Run {
    fn start(&self, stdin: StdioMode, stdout: StdioMode) -> Option<Killed> {
        let mut spec = self
            .fence
            .process_spec(self.program.as_os_str(), &self.args);
        if let Some((_, scratch)) = self.fence.vars().iter().find(|(name, _)| *name == "TEMP") {
            spec.cwd = scratch.clone();
        }
        spec.stdin = stdin;
        spec.stdout = stdout;
        spec.stderr = StdioMode::Null;
        os::spawn_in_process_tree(&spec).ok().map(Killed)
    }

    fn billing(&self) -> Result<Value, EngineError> {
        let not_started = || failed(GROK.not_started);
        let deadline = Instant::now() + self.timeout;
        let mut child = self
            .start(StdioMode::Pipe, StdioMode::Pipe)
            .ok_or_else(not_started)?;
        let mut stdin = child.0.take_stdin().ok_or_else(not_started)?;
        let stdout = child.0.take_stdout().ok_or_else(not_started)?;
        let (tx, lines) = mpsc::sync_channel::<Vec<u8>>(CHUNKS_QUEUED);
        thread::Builder::new()
            .name("forge-grok-limits".to_owned())
            .spawn(move || {
                let mut reader = BoundedLineReader::new(stdout);
                while let Ok(LineRead::Line(line)) = reader.read_line() {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            })
            .map_err(|_| not_started())?;
        let mut send = |message: Value| {
            stdin
                .write_all(format!("{message}\n").as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|_| failed(GROK.unreadable))
        };
        send(initialize())?;
        response(&lines, 1, deadline)?;
        send(json!({"jsonrpc": "2.0", "id": 2, "method": "_x.ai/billing", "params": {}}))?;
        response(&lines, 2, deadline)
    }

    fn answer(&self, says: &Says) -> Result<Value, EngineError> {
        let deadline = Instant::now() + self.timeout;
        let mut child = self
            .start(StdioMode::Null, StdioMode::Pipe)
            .ok_or_else(|| failed(says.not_started))?;
        let mut stdout = child
            .0
            .take_stdout()
            .ok_or_else(|| failed(says.not_started))?;
        let (tx, chunks) = mpsc::sync_channel::<Vec<u8>>(CHUNKS_QUEUED);
        thread::Builder::new()
            .name("forge-agent-limits".to_owned())
            .spawn(move || {
                let mut buffer = [0_u8; 4096];
                while let Ok(read @ 1..) = stdout.read(&mut buffer) {
                    let Some(chunk) = buffer.get(..read) else {
                        return;
                    };
                    if tx.send(chunk.to_vec()).is_err() {
                        return;
                    }
                }
            })
            .map_err(|_| failed(says.not_started))?;
        let mut said = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match chunks.recv_timeout(left) {
                Ok(chunk) => said.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed(says.timed_out)),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(failed(says.unreadable));
                }
            }
            if said.len() > MAX_ANSWER_BYTES || Instant::now() > deadline {
                return Err(failed(says.unreadable));
            }
            let Some(start) = said.iter().position(|byte| *byte == b'{') else {
                continue;
            };
            let mut values = serde_json::Deserializer::from_slice(said.get(start..).unwrap_or(&[]))
                .into_iter::<Value>();
            match values.next() {
                Some(Ok(value)) => return Ok(value),
                Some(Err(err)) if err.is_eof() => {}
                _ => return Err(failed(says.unreadable)),
            }
        }
    }
}

fn response(
    lines: &mpsc::Receiver<Vec<u8>>,
    id: u64,
    deadline: Instant,
) -> Result<Value, EngineError> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = match lines.recv_timeout(left) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed(GROK.timed_out)),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed(GROK.unreadable)),
        };
        if Instant::now() > deadline {
            return Err(failed(GROK.timed_out));
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) != Some(id) || message.get("method").is_some()
        {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(refusal(error, &GROK));
        }
        return Ok(message["result"].take());
    }
}

fn initialize() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": 1, "clientCapabilities": {}}})
}

fn percent(value: f64) -> u8 {
    value.round().clamp(0.0, 100.0) as u8
}

fn window(name: String, used_percent: u8, resets_at_ms: Option<i64>) -> PlanWindow {
    PlanWindow {
        name,
        used_percent: Some(used_percent),
        used_units: None,
        limit_units: None,
        unit: None,
        resets_at_ms,
    }
}

fn refusal(answer: &Value, says: &Says) -> EngineError {
    let said = answer.to_string().to_ascii_lowercase();
    let signed_out = [
        "unauthorized",
        "unauthenticated",
        "authentication",
        "log in",
        "login",
        "signed in",
        "sign in",
    ]
    .iter()
    .any(|word| said.contains(word));
    failed(if signed_out {
        says.not_signed_in
    } else {
        says.refused
    })
}

fn antigravity_windows(answer: &Value) -> Result<Vec<PlanWindow>, EngineError> {
    let status = answer
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| failed(ANTIGRAVITY.unreadable))?;
    if status != "SUCCESS" {
        return Err(refusal(answer, &ANTIGRAVITY));
    }
    let groups = answer
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or_else(|| failed(ANTIGRAVITY.unreadable))?;
    let mut windows = Vec::new();
    for group in groups {
        let suffix = (groups.len() > 1)
            .then(|| group_name(group.get("name").and_then(Value::as_str)?))
            .flatten();
        let buckets = group.get("buckets").and_then(Value::as_array);
        for bucket in buckets.into_iter().flatten() {
            let Some(left) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let said = ["window", "id"]
                .iter()
                .find_map(|key| bucket.get(key).and_then(Value::as_str));
            let Some(mut name) = said.and_then(window_name) else {
                continue;
            };
            if let Some(suffix) = &suffix {
                name = format!("{name}@{suffix}");
            }
            let resets = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(|text| OffsetDateTime::parse(text, &Rfc3339).ok())
                .and_then(|at| i64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok());
            windows.push(window(name, percent(100.0 - left * 100.0), resets));
        }
    }
    windows.truncate(MAX_WINDOWS);
    if windows.is_empty() {
        return Err(failed(ANTIGRAVITY.unreadable));
    }
    Ok(windows)
}

fn group_name(name: &str) -> Option<String> {
    let short: String = name
        .strip_suffix(" Models")
        .or_else(|| name.strip_suffix(" models"))
        .unwrap_or(name)
        .chars()
        .filter(|c| !c.is_control() && *c != '@')
        .take(MAX_GROUP_CHARS)
        .collect();
    let short = short.trim();
    (!short.is_empty()).then(|| short.to_owned())
}

fn window_name(said: &str) -> Option<String> {
    let said = said.to_ascii_lowercase().replace(['-', '_', ' '], "");
    let name = if said.contains("week") {
        "seven_day"
    } else if said.contains("month") {
        "month"
    } else if said.contains("5h") || said.contains("fivehour") || said.contains("5hour") {
        "five_hour"
    } else if said.contains("daily") || said == "day" || said == "24h" {
        "day"
    } else {
        return None;
    };
    Some(name.to_owned())
}

fn opencode_windows(answer: &Value) -> Result<Vec<PlanWindow>, EngineError> {
    let data = match answer.get("data") {
        Some(Value::Null) => return Err(failed(OPENCODE.not_signed_in)),
        Some(data @ Value::Object(_)) => data,
        Some(_) => return Err(failed(OPENCODE.unreadable)),
        None => return Err(refusal(answer, &OPENCODE)),
    };
    let go = match data.get("go") {
        Some(go @ Value::Object(_)) => go,
        None | Some(Value::Null) => return Err(failed(OPENCODE_NO_PLAN)),
        Some(_) => return Err(failed(OPENCODE.unreadable)),
    };
    let windows: Vec<PlanWindow> = [
        ("rolling", "five_hour"),
        ("weekly", "seven_day"),
        ("monthly", "month"),
    ]
    .iter()
    .filter_map(|(key, name)| {
        let read = go.get(key)?;
        let used = read.get("percent").and_then(Value::as_f64)?;
        let resets = read
            .get("resetsAt")
            .and_then(Value::as_f64)
            .map(|at| at as i64);
        Some(window((*name).to_owned(), percent(used), resets))
    })
    .collect();
    if windows.is_empty() {
        return Err(failed(OPENCODE.unreadable));
    }
    Ok(windows)
}

fn found<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|below| found(below, key))),
        Value::Array(items) => items.iter().find_map(|below| found(below, key)),
        _ => None,
    }
}

fn time_ms(value: &Value) -> Option<i64> {
    if let Some(text) = value.as_str() {
        let at = OffsetDateTime::parse(text, &Rfc3339).ok()?;
        return i64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok();
    }
    let number = value.as_i64().filter(|at| *at > 0)?;
    if number < 100_000_000_000 {
        number.checked_mul(1000)
    } else {
        Some(number)
    }
}

fn grok_windows(result: &Value) -> Result<Vec<PlanWindow>, EngineError> {
    let used = found(result, "creditUsagePercent")
        .and_then(Value::as_f64)
        .ok_or_else(|| failed(GROK.unreadable))?;
    let resets = found(result, "billingPeriodEnd").and_then(time_ms);
    Ok(vec![window("period".to_owned(), percent(used), resets)])
}

struct DevinStatus {
    fetched_at_secs: i64,
    windows: Vec<PlanWindow>,
}

fn devin(run: &Run, folders: &[PathBuf]) -> Result<(i64, Vec<PlanWindow>), EngineError> {
    let before = newest_status(folders);
    let started = refresh_devin(run, folders, before.as_ref().map(|s| s.fetched_at_secs));
    match newest_status(folders) {
        Some(status) => Ok((status.fetched_at_secs.saturating_mul(1000), status.windows)),
        None => Err(failed(if started {
            DEVIN_NO_READING
        } else {
            DEVIN_NOT_STARTED
        })),
    }
}

fn refresh_devin(run: &Run, folders: &[PathBuf], before: Option<i64>) -> bool {
    let deadline = Instant::now() + run.timeout;
    let Some(mut child) = run.start(StdioMode::Pipe, StdioMode::Null) else {
        return false;
    };
    let Some(mut stdin) = child.0.take_stdin() else {
        return false;
    };
    if stdin
        .write_all(format!("{}\n", initialize()).as_bytes())
        .and_then(|()| stdin.flush())
        .is_err()
    {
        return true;
    }
    while Instant::now() < deadline {
        let exited = !matches!(child.0.try_wait(), Ok(None));
        if newest_status(folders).map(|s| s.fetched_at_secs) != before || exited {
            break;
        }
        thread::sleep(POLL);
    }
    true
}

fn status_file_name(name: &str) -> bool {
    name.strip_prefix("user_status.")
        .and_then(|rest| rest.strip_suffix(".bin"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn newest_status(folders: &[PathBuf]) -> Option<DevinStatus> {
    folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| entry.file_name().to_str().is_some_and(status_file_name))
        .filter_map(|entry| read_status(&entry.path()))
        .max_by_key(|status| status.fetched_at_secs)
}

fn read_status(path: &Path) -> Option<DevinStatus> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_STATUS_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let file: Value = serde_json::from_slice(&bytes).ok()?;
    if file.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let fetched_at_secs = file.get("fetched_at_secs").and_then(Value::as_i64)?;
    let payload = STANDARD
        .decode(file.get("payload").and_then(Value::as_str)?)
        .ok()?;
    let windows = devin_windows(&payload)?;
    Some(DevinStatus {
        fetched_at_secs,
        windows,
    })
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Other,
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn fields(mut bytes: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut found = Vec::new();
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let field = match tag & 7 {
            0 => Field::Number(varint(&mut bytes)?),
            wire @ (1 | 2 | 5) => {
                let length = match wire {
                    1 => 8,
                    5 => 4,
                    _ => usize::try_from(varint(&mut bytes)?).ok()?,
                };
                let taken = bytes.get(..length)?;
                bytes = bytes.get(length..)?;
                if wire == 2 {
                    Field::Bytes(taken)
                } else {
                    Field::Other
                }
            }
            _ => return None,
        };
        found.push((tag >> 3, field));
    }
    Some(found)
}

fn devin_windows(payload: &[u8]) -> Option<Vec<PlanWindow>> {
    let plan = fields(payload)?.into_iter().find_map(|field| match field {
        (13, Field::Bytes(plan)) => Some(plan),
        _ => None,
    })?;
    let plan = fields(plan)?;
    let number = |wanted: u64| {
        plan.iter().rev().find_map(|field| match field {
            (at, Field::Number(value)) if *at == wanted => Some(*value),
            _ => None,
        })
    };
    let windows: Vec<PlanWindow> = [("day", 14, 17), ("seven_day", 15, 18)]
        .into_iter()
        .filter_map(|(name, left_at, resets_at)| {
            let resets = number(resets_at)
                .and_then(|secs| i64::try_from(secs).ok())
                .and_then(|secs| secs.checked_mul(1000));
            let left = match number(left_at) {
                Some(left) => left,
                None => resets.map(|_| 0)?,
            };
            let used = 100 - u8::try_from(left.min(100)).ok()?;
            Some(window(name.to_owned(), used, resets))
        })
        .collect();
    (!windows.is_empty()).then_some(windows)
}
