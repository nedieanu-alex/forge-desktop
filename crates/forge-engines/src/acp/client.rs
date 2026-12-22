use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use forge_paths::fence::ProcessFence;
use forge_paths::os::{self, ContainedChild, StdioMode};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::acp::AcpLaunch;
use crate::acp::wire::{self, Incoming};
use crate::registry::cmd_exe_path;
use crate::resolve::ResolvedProgram;
use crate::runner_lines::{BoundedLineReader, LineRead, MAX_LINE_BYTES};

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(20);
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
pub const SET_OPTION_TIMEOUT: Duration = Duration::from_secs(10);
pub const TICK: Duration = Duration::from_millis(25);

const STDERR_RING_BYTES: usize = 64 * 1024;
const STDERR_CHUNK_BYTES: usize = 8 * 1024;
const TAIL_CHARS: usize = 500;
const EXIT_WAIT: Duration = Duration::from_secs(1);
const CMD_METACHARACTERS: [char; 9] = ['&', '|', '<', '>', '^', '%', '!', '"', '\n'];

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("cannot start the agent: {0}")]
    Spawn(#[source] io::Error),
    #[error("the agent did not answer {step} in time{}", tail_suffix(.stderr_tail))]
    Timeout {
        step: &'static str,
        stderr_tail: String,
    },
    #[error("the agent is not signed in ({})", .methods.join(", "))]
    NotSignedIn { methods: Vec<String> },
    #[error("the agent answered with error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("the agent exited{} before answering{}", code_suffix(*.code), tail_suffix(.stderr_tail))]
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
}

pub fn tail_suffix(tail: &str) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        format!("; stderr tail: {tail}")
    }
}

pub fn code_suffix(code: Option<i32>) -> String {
    code.map(|code| format!(" with code {code}"))
        .unwrap_or_default()
}

pub fn is_auth_error(code: i64, message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    code == wire::AUTH_REQUIRED
        || [
            "auth",
            "sign in",
            "signed in",
            "log in",
            "login",
            "logged in",
        ]
        .iter()
        .any(|part| message.contains(part))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Interrupted,
    Idle,
    Ceiling,
}

#[derive(Debug)]
pub enum CallError {
    Acp(AcpError),
    Stop(Stop),
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub step: &'static str,
    pub step_timeout: Option<Duration>,
    pub idle: Option<Duration>,
    pub ceiling: Option<Instant>,
}

pub trait Handler {
    fn notification(&mut self, out: &Outbox, method: &str, params: Value);
    fn request(&mut self, out: &Outbox, id: Value, method: &str, params: Value);
    fn tick(&mut self, _out: &Outbox) -> Option<Stop> {
        None
    }
}

pub struct NoHandler;

impl Handler for NoHandler {
    fn notification(&mut self, _out: &Outbox, method: &str, _params: Value) {
        tracing::debug!(method, "acp notification ignored");
    }

    fn request(&mut self, out: &Outbox, id: Value, method: &str, _params: Value) {
        out.respond_error(
            id,
            wire::METHOD_NOT_FOUND,
            &format!("{method} is not served"),
        );
    }
}

pub struct Outbox {
    tx: Option<std_mpsc::Sender<Vec<u8>>>,
}

impl Outbox {
    fn send(&self, line: Vec<u8>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(line);
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(wire::notification_line(method, params));
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.send(wire::response_line(id, result));
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        self.send(wire::error_line(id, code, message));
    }
}

enum StdoutEvent {
    Line(Vec<u8>),
    TooLong(usize),
    Eof,
    Error(String),
}

struct Activity {
    epoch: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    fn touch(&self) {
        let ms = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_ms.store(ms, Ordering::Relaxed);
    }

    fn last(&self) -> Instant {
        self.epoch + Duration::from_millis(self.last_ms.load(Ordering::Relaxed))
    }
}

struct Touching<R> {
    inner: R,
    activity: Arc<Activity>,
}

impl<R: Read> Read for Touching<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        if count > 0 {
            self.activity.touch();
        }
        Ok(count)
    }
}

type StderrRing = Arc<Mutex<VecDeque<u8>>>;

struct Pipes {
    stdin: std_mpsc::Sender<Vec<u8>>,
    lines: mpsc::UnboundedReceiver<StdoutEvent>,
    stderr: StderrRing,
    stderr_done: Arc<AtomicBool>,
    activity: Arc<Activity>,
}

pub struct AcpClient {
    child: ContainedChild,
    out: Outbox,
    lines: mpsc::UnboundedReceiver<StdoutEvent>,
    stderr: StderrRing,
    stderr_done: Arc<AtomicBool>,
    activity: Arc<Activity>,
    next_id: u64,
}

pub fn command_line(launch: &AcpLaunch) -> io::Result<(OsString, Vec<OsString>)> {
    let args = launch.args.iter().map(OsString::from);
    Ok(match &launch.program {
        ResolvedProgram::Native { executable } => (executable.clone().into(), args.collect()),
        ResolvedProgram::NodeScript { node, script, .. } => (
            node.clone().into(),
            std::iter::once(script.clone().into_os_string())
                .chain(args)
                .collect(),
        ),
        ResolvedProgram::CmdShim { shim } => {
            if launch
                .args
                .iter()
                .any(|arg| arg.contains(CMD_METACHARACTERS))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "an argument holds a cmd.exe metacharacter",
                ));
            }
            (
                cmd_exe_path().into_os_string(),
                [
                    OsString::from("/d"),
                    OsString::from("/c"),
                    shim.clone().into_os_string(),
                ]
                .into_iter()
                .chain(args)
                .collect(),
            )
        }
    })
}

fn spawn_named(name: &'static str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(drop)
}

impl AcpClient {
    pub fn spawn(launch: &AcpLaunch, fence: &ProcessFence, cwd: &Path) -> Result<Self, AcpError> {
        let (program, args) = command_line(launch).map_err(AcpError::Spawn)?;
        let mut spec = fence.process_spec(&program, &args);
        spec.cwd = cwd.to_path_buf();
        spec.stdin = StdioMode::Pipe;
        spec.stdout = StdioMode::Pipe;
        spec.stderr = StdioMode::Pipe;
        let mut child = os::spawn_in_process_tree(&spec).map_err(AcpError::Spawn)?;
        match Self::start_threads(&mut child) {
            Ok(pipes) => Ok(AcpClient {
                child,
                out: Outbox {
                    tx: Some(pipes.stdin),
                },
                lines: pipes.lines,
                stderr: pipes.stderr,
                stderr_done: pipes.stderr_done,
                activity: pipes.activity,
                next_id: 1,
            }),
            Err(err) => {
                let _ = child.terminate_tree(Duration::ZERO);
                Err(AcpError::Spawn(err))
            }
        }
    }

    fn start_threads(child: &mut ContainedChild) -> io::Result<Pipes> {
        let missing = |pipe: &str| io::Error::other(format!("the agent has no {pipe} pipe"));
        let mut stdin = child.take_stdin().ok_or_else(|| missing("stdin"))?;
        let stdout = child.take_stdout().ok_or_else(|| missing("stdout"))?;
        let mut stderr = child.take_stderr().ok_or_else(|| missing("stderr"))?;
        let activity = Arc::new(Activity {
            epoch: Instant::now(),
            last_ms: AtomicU64::new(0),
        });

        let (line_tx, line_rx) = mpsc::unbounded_channel();
        let stdout_activity = activity.clone();
        spawn_named("forge-acp-stdout", move || {
            let mut reader = BoundedLineReader::new(Touching {
                inner: stdout,
                activity: stdout_activity,
            });
            loop {
                let event = match reader.read_line() {
                    Ok(LineRead::Line(line)) => StdoutEvent::Line(line),
                    Ok(LineRead::TooLong { seen }) => StdoutEvent::TooLong(seen),
                    Ok(LineRead::Eof) => StdoutEvent::Eof,
                    Err(err) => StdoutEvent::Error(err.to_string()),
                };
                let last = !matches!(event, StdoutEvent::Line(_));
                if line_tx.send(event).is_err() || last {
                    return;
                }
            }
        })?;

        let ring: StderrRing = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_RING_BYTES)));
        let stderr_done = Arc::new(AtomicBool::new(false));
        let (thread_ring, thread_done, stderr_activity) =
            (ring.clone(), stderr_done.clone(), activity.clone());
        spawn_named("forge-acp-stderr", move || {
            let mut buf = vec![0u8; STDERR_CHUNK_BYTES];
            while let Ok(count) = stderr.read(&mut buf) {
                if count == 0 {
                    break;
                }
                stderr_activity.touch();
                if let Ok(mut ring) = thread_ring.lock() {
                    for byte in buf.iter().take(count) {
                        if ring.len() == STDERR_RING_BYTES {
                            ring.pop_front();
                        }
                        ring.push_back(*byte);
                    }
                }
            }
            thread_done.store(true, Ordering::SeqCst);
        })?;

        let (write_tx, write_rx) = std_mpsc::channel::<Vec<u8>>();
        spawn_named("forge-acp-stdin", move || {
            for line in write_rx {
                if stdin.write_all(&line).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        })?;
        Ok(Pipes {
            stdin: write_tx,
            lines: line_rx,
            stderr: ring,
            stderr_done,
            activity,
        })
    }

    pub fn outbox(&self) -> &Outbox {
        &self.out
    }

    pub fn stderr_tail(&self) -> String {
        let bytes: Vec<u8> = self
            .stderr
            .lock()
            .map(|ring| ring.iter().copied().collect())
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim();
        let count = text.chars().count();
        text.chars()
            .skip(count.saturating_sub(TAIL_CHARS))
            .collect()
    }

    pub async fn call<H: Handler + ?Sized>(
        &mut self,
        method: &str,
        params: Value,
        limits: Limits,
        handler: &mut H,
    ) -> Result<Value, CallError> {
        let id = self.next_id;
        self.next_id += 1;
        self.out.send(wire::request_line(id, method, params));
        let started = Instant::now();
        loop {
            if let Some(stop) = handler.tick(&self.out) {
                return Err(CallError::Stop(stop));
            }
            let now = Instant::now();
            if limits.ceiling.is_some_and(|ceiling| now >= ceiling) {
                return Err(CallError::Stop(Stop::Ceiling));
            }
            if limits
                .idle
                .is_some_and(|idle| now.duration_since(self.activity.last()) >= idle)
            {
                return Err(CallError::Stop(Stop::Idle));
            }
            if limits
                .step_timeout
                .is_some_and(|limit| now.duration_since(started) >= limit)
            {
                return Err(CallError::Acp(AcpError::Timeout {
                    step: limits.step,
                    stderr_tail: self.stderr_tail(),
                }));
            }
            let event = match tokio::time::timeout(TICK, self.lines.recv()).await {
                Err(_) => continue,
                Ok(event) => event,
            };
            let line = match event {
                Some(StdoutEvent::Line(line)) => line,
                Some(StdoutEvent::Eof) | None => {
                    return Err(CallError::Acp(self.exited().await));
                }
                Some(StdoutEvent::TooLong(seen)) => {
                    return Err(CallError::Acp(AcpError::Protocol(format!(
                        "the agent sent a line over {MAX_LINE_BYTES} bytes ({seen} seen)"
                    ))));
                }
                Some(StdoutEvent::Error(err)) => {
                    return Err(CallError::Acp(AcpError::Protocol(format!(
                        "reading the agent's output failed: {err}"
                    ))));
                }
            };
            match wire::parse_incoming(&line) {
                Ok(Incoming::Response { id: reply, result }) => {
                    if reply.as_u64() != Some(id) {
                        tracing::debug!(%reply, "acp response for another request ignored");
                        continue;
                    }
                    return result.map_err(|error| {
                        CallError::Acp(AcpError::Rpc {
                            code: error.code,
                            message: error.message,
                        })
                    });
                }
                Ok(Incoming::Request { id, method, params }) => {
                    handler.request(&self.out, id, &method, params);
                }
                Ok(Incoming::Notification { method, params }) => {
                    handler.notification(&self.out, &method, params);
                }
                Err(reason) => {
                    tracing::debug!(%reason, "acp stdout line is not JSON-RPC");
                }
            }
        }
    }

    async fn exited(&mut self) -> AcpError {
        let deadline = Instant::now() + EXIT_WAIT;
        let mut code = None;
        while Instant::now() < deadline {
            if code.is_none()
                && let Ok(Some(exit)) = self.child.try_wait()
            {
                code = Some(exit.code);
            }
            if code.is_some() && self.stderr_done.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(TICK).await;
        }
        AcpError::Exited {
            code: code.flatten(),
            stderr_tail: self.stderr_tail(),
        }
    }

    pub async fn finish(&mut self, grace: Duration) {
        self.out.tx = None;
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                break;
            }
            tokio::time::sleep(TICK).await;
        }
        self.terminate(grace);
    }

    pub fn terminate(&mut self, grace: Duration) {
        self.out.tx = None;
        if let Err(err) = self.child.terminate_tree(grace) {
            tracing::warn!(%err, "acp agent tree did not end cleanly");
        }
    }
}
