use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use forge_core::engine::{EngineKind, PlanUsage, PlanWindow};
use forge_core::now_ms;
use forge_paths::fence::ProcessFence;
use forge_paths::os::{self, ContainedChild, StdioMode};
use serde_json::{Value, json};

use crate::backend::BoxFuture;
use crate::error::EngineError;
use crate::plan_usage::PlanUsageReader;
use crate::registry::launch_prefix;
use crate::resolve::ResolvedProgram;
use crate::runner_lines::{BoundedLineReader, LineRead};

pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
const KILL_GRACE: Duration = Duration::from_millis(500);
const LINES_QUEUED: usize = 64;

pub const NOT_SIGNED_IN: &str =
    "Codex is not signed in with a ChatGPT plan. Run `codex login`, then check again.";
pub const TIMED_OUT: &str = "Codex did not answer in time. Check again in a moment.";
pub const UNREADABLE: &str =
    "Codex gave an answer Forge could not read. Update Codex, then check again.";
pub const REFUSED: &str =
    "Codex could not read its limits. Check that it is online, then try again.";
pub const NOT_STARTED: &str = "Codex could not be started. Check that it is installed and runs.";

pub struct CodexLimits {
    program: ResolvedProgram,
    args: &'static [&'static str],
    fence: ProcessFence,
    timeout: Duration,
}

impl CodexLimits {
    pub fn new(
        program: ResolvedProgram,
        args: &'static [&'static str],
        fence: ProcessFence,
    ) -> Self {
        CodexLimits {
            program,
            args,
            fence,
            timeout: READ_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl PlanUsageReader for CodexLimits {
    fn engine(&self) -> EngineKind {
        EngineKind::Codex
    }

    fn read<'a>(&'a self) -> BoxFuture<'a, Result<PlanUsage, EngineError>> {
        let (program, prefix) = launch_prefix(&self.program);
        let args: Vec<OsString> = prefix
            .into_iter()
            .chain(self.args.iter().map(OsString::from))
            .collect();
        let fence = self.fence.clone();
        let timeout = self.timeout;
        Box::pin(async move {
            tokio::task::spawn_blocking(move || ask(&fence, program, args, timeout))
                .await
                .map_err(|_| failed(NOT_STARTED))?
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

fn ask(
    fence: &ProcessFence,
    program: PathBuf,
    args: Vec<OsString>,
    timeout: Duration,
) -> Result<PlanUsage, EngineError> {
    let deadline = Instant::now() + timeout;
    let mut spec = fence.process_spec(program.as_os_str(), &args);
    spec.stdin = StdioMode::Pipe;
    spec.stdout = StdioMode::Pipe;
    spec.stderr = StdioMode::Null;
    let mut child = Killed(os::spawn_in_process_tree(&spec).map_err(|_| failed(NOT_STARTED))?);
    let mut stdin = child.0.take_stdin().ok_or_else(|| failed(NOT_STARTED))?;
    let stdout = child.0.take_stdout().ok_or_else(|| failed(NOT_STARTED))?;
    let (tx, lines) = mpsc::sync_channel::<Vec<u8>>(LINES_QUEUED);
    thread::Builder::new()
        .name("forge-codex-limits".to_owned())
        .spawn(move || {
            let mut reader = BoundedLineReader::new(stdout);
            while let Ok(LineRead::Line(line)) = reader.read_line() {
                if tx.send(line).is_err() {
                    return;
                }
            }
        })
        .map_err(|_| failed(NOT_STARTED))?;
    let mut send = |message: Value| {
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| failed(UNREADABLE))
    };
    send(
        json!({"id": 0, "method": "initialize", "params": {"clientInfo": {
            "name": "forge", "title": "Forge", "version": env!("CARGO_PKG_VERSION")
        }}}),
    )?;
    answer(&lines, 0, deadline)?;
    send(json!({"method": "initialized"}))?;
    send(json!({"id": 1, "method": "account/rateLimits/read"}))?;
    let result = answer(&lines, 1, deadline)?;
    windows_of(&result)
        .map(|windows| PlanUsage {
            engine: EngineKind::Codex,
            agent: None,
            captured_at_ms: now_ms(),
            windows,
        })
        .ok_or_else(|| failed(UNREADABLE))
}

fn answer(
    lines: &mpsc::Receiver<Vec<u8>>,
    id: u64,
    deadline: Instant,
) -> Result<Value, EngineError> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = match lines.recv_timeout(left) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed(TIMED_OUT)),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed(UNREADABLE)),
        };
        if Instant::now() > deadline {
            return Err(failed(TIMED_OUT));
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) != Some(id) || message.get("method").is_some()
        {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(failed(refusal(error)));
        }
        return Ok(message["result"].take());
    }
}

fn refusal(error: &Value) -> &'static str {
    let said = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ["auth", "log in", "login", "signed in", "sign in"]
        .iter()
        .any(|word| said.contains(word))
    {
        NOT_SIGNED_IN
    } else {
        REFUSED
    }
}

fn window_of(snapshot: &Value, slot: &str, usual_minutes: u64) -> Option<PlanWindow> {
    let window = snapshot.get(slot)?;
    let used = window.get("usedPercent").and_then(Value::as_f64)?;
    let minutes = window
        .get("windowDurationMins")
        .and_then(Value::as_u64)
        .unwrap_or(usual_minutes);
    Some(PlanWindow {
        name: match minutes {
            300 => "five_hour".to_owned(),
            10_080 => "seven_day".to_owned(),
            other => format!("{other}_min"),
        },
        used_percent: Some(used.round().clamp(0.0, 100.0) as u8),
        used_units: None,
        limit_units: None,
        unit: None,
        resets_at_ms: window
            .get("resetsAt")
            .and_then(Value::as_i64)
            .and_then(|seconds| seconds.checked_mul(1000)),
    })
}

fn windows_of(result: &Value) -> Option<Vec<PlanWindow>> {
    let read = |snapshot: Option<&Value>| -> Vec<PlanWindow> {
        snapshot.map_or_else(Vec::new, |snapshot| {
            [
                window_of(snapshot, "primary", 300),
                window_of(snapshot, "secondary", 10_080),
            ]
            .into_iter()
            .flatten()
            .collect()
        })
    };
    let mut windows = read(result.get("rateLimits"));
    if windows.is_empty() {
        windows = read(result.pointer("/rateLimitsByLimitId/codex"));
    }
    (!windows.is_empty()).then_some(windows)
}
