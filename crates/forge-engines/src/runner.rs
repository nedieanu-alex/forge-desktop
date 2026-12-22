//! Process runner: stdin writing, stdout/stderr draining, timeout enforcement, tree termination.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use forge_core::engine::{EngineErrorKind, EngineEvent, TimeoutKind, TurnEnd};
use forge_paths::fence::ProcessFence;
use forge_paths::os::{self, ContainedChild, ProcessExit, StdioMode};

use crate::backend::{TimeoutPolicy, Turn, TurnControl};
use crate::error::EngineError;
use crate::registry::{LaunchSpec, StdinPlan};
use crate::runner_lines::{BoundedLineReader, LineRead};
use crate::stream_parser::StreamParser;

const EVENT_CAPACITY: usize = 1024;
const STDERR_RING_BYTES: usize = 64 * 1024;
const STDERR_CHUNK_BYTES: usize = 8 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

type StderrRing = Arc<std::sync::Mutex<VecDeque<u8>>>;

/// Runs CLI engine processes inside the process fence. Cloneable because the fence is
/// immutable after construction.
#[derive(Clone)]
pub struct ProcessRunner {
    fence: ProcessFence,
}

impl ProcessRunner {
    pub fn new(fence: ProcessFence) -> Self {
        ProcessRunner { fence }
    }

    pub fn fence(&self) -> &ProcessFence {
        &self.fence
    }

    /// Start one process turn. Startup failure returns an error and creates no turn; after
    /// startup the runner owns exactly one terminal event and outcome.
    pub async fn run(
        &self,
        spec: LaunchSpec,
        parser: Box<dyn StreamParser>,
        timeouts: TimeoutPolicy,
    ) -> Result<Turn, EngineError> {
        let stdin_plan = spec.stdin;
        let mut process_spec = self
            .fence
            .process_spec(spec.program.as_os_str(), &spec.args);
        process_spec.env_overrides.extend(spec.env);
        process_spec.stdin = match stdin_plan {
            StdinPlan::Null => StdioMode::Null,
            StdinPlan::WriteThenClose(_) | StdinPlan::WriteThenKeepOpen(_) => StdioMode::Pipe,
        };
        process_spec.stdout = StdioMode::Pipe;
        process_spec.stderr = StdioMode::Pipe;

        let mut child = os::spawn_in_process_tree(&process_spec).map_err(EngineError::Spawn)?;
        let stdin = child.take_stdin();
        let stdout = child
            .take_stdout()
            .ok_or_else(|| EngineError::Process("spawned child has no stdout pipe".to_string()))?;
        let stderr = child
            .take_stderr()
            .ok_or_else(|| EngineError::Process("spawned child has no stderr pipe".to_string()))?;

        let (pipe_tx, pipe_rx) = std_mpsc::channel();
        let stdout_handle = spawn_named("forge-engine-stdout", {
            let pipe_tx = pipe_tx.clone();
            move || read_stdout(stdout, pipe_tx)
        });
        let stdout_handle = match stdout_handle {
            Ok(handle) => handle,
            Err(source) => {
                let _ = child.terminate_tree(timeouts.kill_grace);
                return Err(thread_start_error("stdout", source));
            }
        };
        let stderr_ring: StderrRing = Arc::new(std::sync::Mutex::new(VecDeque::with_capacity(
            STDERR_RING_BYTES,
        )));
        let stderr_handle = spawn_named("forge-engine-stderr", {
            let pipe_tx = pipe_tx.clone();
            let stderr_ring = stderr_ring.clone();
            move || read_stderr(stderr, pipe_tx, stderr_ring)
        });
        let stderr_handle = match stderr_handle {
            Ok(handle) => handle,
            Err(source) => {
                let _ = child.terminate_tree(timeouts.kill_grace);
                return Err(thread_start_error("stderr", source));
            }
        };

        let (stdin_close_tx, stdin_close_rx) = std_mpsc::channel();
        let stdin_handle = spawn_named("forge-engine-stdin", {
            let pipe_tx = pipe_tx.clone();
            move || write_stdin(stdin, stdin_plan, stdin_close_rx, pipe_tx)
        });
        let stdin_handle = match stdin_handle {
            Ok(handle) => handle,
            Err(source) => {
                let _ = child.terminate_tree(timeouts.kill_grace);
                return Err(thread_start_error("stdin", source));
            }
        };

        let (public_event_tx, event_rx) = tokio::sync::mpsc::channel(EVENT_CAPACITY);
        let event_probe = public_event_tx.clone();
        let (event_tx, mut queued_events) = tokio::sync::mpsc::unbounded_channel();
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            while let Some(event) = queued_events.recv().await {
                if public_event_tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        let control = TurnControl::new();
        let turn_control = control.clone();
        let supervisor_control = control.clone();
        let supervisor = Supervisor {
            child,
            parser,
            pipe_rx,
            event_tx,
            event_probe,
            completion_tx,
            stderr_ring,
            control: supervisor_control,
            timeouts,
            stdin_close: stdin_close_tx,
            threads: vec![stdout_handle, stderr_handle, stdin_handle],
        };
        let supervisor_handle = spawn_named("forge-engine-turn", move || supervisor.run());
        match supervisor_handle {
            Ok(_handle) => {
                // The supervisor is intentionally detached: its completion and event channels
                // are the turn lifecycle, and they close even if joining is impossible here.
                Ok(Turn::new(event_rx, completion_rx, turn_control))
            }
            Err(source) => Err(thread_start_error("turn supervisor", source)),
        }
    }
}

fn spawn_named(
    name: &'static str,
    work: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.to_string()).spawn(work)
}

fn thread_start_error(thread: &str, source: io::Error) -> EngineError {
    EngineError::Process(format!("cannot start {thread} thread: {source}"))
}

enum PipeMessage {
    StdoutBytes,
    StdoutLine(Vec<u8>),
    StdoutTooLong(usize),
    StdoutEof,
    StdoutError(String),
    StderrBytes,
    StderrEof,
    StderrError(String),
    StdinError(String),
}

struct CountingStdout {
    file: std::fs::File,
    tx: std_mpsc::Sender<PipeMessage>,
}

impl Read for CountingStdout {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buf)?;
        if count > 0 {
            let _ = self.tx.send(PipeMessage::StdoutBytes);
        }
        Ok(count)
    }
}

fn read_stdout(stdout: std::fs::File, tx: std_mpsc::Sender<PipeMessage>) {
    let counting = CountingStdout {
        file: stdout,
        tx: tx.clone(),
    };
    let mut lines = BoundedLineReader::new(counting);
    loop {
        match lines.read_line() {
            Ok(LineRead::Line(line)) => {
                if tx.send(PipeMessage::StdoutLine(line)).is_err() {
                    return;
                }
            }
            Ok(LineRead::TooLong { seen }) => {
                let _ = tx.send(PipeMessage::StdoutTooLong(seen));
                return;
            }
            Ok(LineRead::Eof) => {
                let _ = tx.send(PipeMessage::StdoutEof);
                return;
            }
            Err(error) => {
                let _ = tx.send(PipeMessage::StdoutError(error.to_string()));
                return;
            }
        }
    }
}

fn read_stderr(mut stderr: std::fs::File, tx: std_mpsc::Sender<PipeMessage>, ring: StderrRing) {
    let mut buf = [0u8; STDERR_CHUNK_BYTES];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => {
                let _ = tx.send(PipeMessage::StderrEof);
                return;
            }
            Ok(count) => {
                if let Ok(mut ring) = ring.lock() {
                    for byte in &buf[..count] {
                        if ring.len() == STDERR_RING_BYTES {
                            ring.pop_front();
                        }
                        ring.push_back(*byte);
                    }
                }
                if tx.send(PipeMessage::StderrBytes).is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = tx.send(PipeMessage::StderrError(error.to_string()));
                return;
            }
        }
    }
}

fn write_stdin(
    stdin: Option<std::fs::File>,
    plan: StdinPlan,
    close_rx: std_mpsc::Receiver<()>,
    tx: std_mpsc::Sender<PipeMessage>,
) {
    let Some(mut stdin) = stdin else {
        return;
    };
    let (bytes, keep_open) = match plan {
        StdinPlan::Null => return,
        StdinPlan::WriteThenClose(bytes) => (bytes, false),
        StdinPlan::WriteThenKeepOpen(bytes) => (bytes, true),
    };
    if let Err(error) = stdin.write_all(&bytes) {
        let _ = tx.send(PipeMessage::StdinError(error.to_string()));
        return;
    }
    if keep_open {
        let _ = close_rx.recv();
    }
}

struct Supervisor {
    child: ContainedChild,
    parser: Box<dyn StreamParser>,
    pipe_rx: std_mpsc::Receiver<PipeMessage>,
    event_tx: tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    event_probe: tokio::sync::mpsc::Sender<EngineEvent>,
    completion_tx: tokio::sync::oneshot::Sender<Result<TurnEnd, EngineError>>,
    stderr_ring: StderrRing,
    control: TurnControl,
    timeouts: TimeoutPolicy,
    stdin_close: std_mpsc::Sender<()>,
    threads: Vec<JoinHandle<()>>,
}

impl Supervisor {
    fn run(mut self) {
        self.control.set_phase(crate::backend::TurnPhase::Running);
        let started = Instant::now();
        let mut last_activity = started;
        let mut stdout_eof = false;
        let mut stdout_finished = false;
        let mut stderr_eof = false;
        let mut process_exit: Option<ProcessExit> = None;

        let end = loop {
            if self.turn_was_dropped() {
                self.terminate_tree();
                break TurnEnd::Interrupted;
            }
            if self.control.interrupt_requested() {
                self.terminate_tree();
                break TurnEnd::Interrupted;
            }
            let now = Instant::now();
            if now.duration_since(started) >= self.timeouts.ceiling {
                self.terminate_tree();
                break TurnEnd::TimedOut {
                    kind: TimeoutKind::Ceiling,
                };
            }
            if self.control.waits_for_person() {
                last_activity = now;
            }
            if now.duration_since(last_activity) >= self.timeouts.idle {
                self.terminate_tree();
                break TurnEnd::TimedOut {
                    kind: TimeoutKind::Idle,
                };
            }

            if process_exit.is_none() {
                match self.child.try_wait() {
                    Ok(Some(exit)) => {
                        self.terminate_tree();
                        process_exit = Some(exit);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let message = self.with_stderr_context(
                            format!("cannot read child exit status: {error}"),
                            &self.stderr_tail(),
                        );
                        self.emit_error(EngineErrorKind::Io, message);
                        self.terminate_tree();
                        break TurnEnd::Failed {
                            kind: EngineErrorKind::Io,
                        };
                    }
                }
            }
            if process_exit.is_some() && stdout_eof && stdout_finished {
                break TurnEnd::Completed {
                    exit_code: process_exit.and_then(|exit| exit.code),
                };
            }

            match self.pipe_rx.recv_timeout(POLL_INTERVAL) {
                Ok(PipeMessage::StdoutBytes) | Ok(PipeMessage::StderrBytes) => {
                    last_activity = Instant::now();
                }
                Ok(PipeMessage::StdoutLine(line)) => {
                    last_activity = Instant::now();
                    match self.parser.feed_line(&line) {
                        Ok(events) => self.emit_events(events),
                        Err(error) => {
                            self.emit_error(
                                EngineErrorKind::StreamMalformed,
                                self.with_stderr_context(
                                    format!("stdout parse failed: {error}"),
                                    &self.stderr_tail(),
                                ),
                            );
                            self.terminate_tree();
                            break TurnEnd::Failed {
                                kind: EngineErrorKind::StreamMalformed,
                            };
                        }
                    }
                }
                Ok(PipeMessage::StdoutTooLong(seen)) => {
                    self.emit_error(
                        EngineErrorKind::StreamTooLarge,
                        format!("stdout line exceeded 8 MiB after at least {seen} bytes"),
                    );
                    self.terminate_tree();
                    break TurnEnd::Failed {
                        kind: EngineErrorKind::StreamTooLarge,
                    };
                }
                Ok(PipeMessage::StdoutEof) => {
                    stdout_eof = true;
                    match self.parser.finish() {
                        Ok(events) => {
                            self.emit_events(events);
                            stdout_finished = true;
                        }
                        Err(error) => {
                            self.emit_error(
                                EngineErrorKind::StreamMalformed,
                                self.with_stderr_context(
                                    format!("stdout final parse failed: {error}"),
                                    &self.stderr_tail(),
                                ),
                            );
                            self.terminate_tree();
                            break TurnEnd::Failed {
                                kind: EngineErrorKind::StreamMalformed,
                            };
                        }
                    }
                }
                Ok(PipeMessage::StdoutError(error)) => {
                    self.emit_error(
                        EngineErrorKind::Io,
                        self.with_stderr_context(
                            format!("stdout read failed: {error}"),
                            &self.stderr_tail(),
                        ),
                    );
                    self.terminate_tree();
                    break TurnEnd::Failed {
                        kind: EngineErrorKind::Io,
                    };
                }
                Ok(PipeMessage::StderrEof) => {
                    stderr_eof = true;
                }
                Ok(PipeMessage::StderrError(error)) => {
                    self.emit_error(EngineErrorKind::Io, format!("stderr read failed: {error}"));
                    self.terminate_tree();
                    break TurnEnd::Failed {
                        kind: EngineErrorKind::Io,
                    };
                }
                Ok(PipeMessage::StdinError(error)) => {
                    self.emit_error(
                        EngineErrorKind::Io,
                        self.with_stderr_context(
                            format!("stdin write failed: {error}"),
                            &self.stderr_tail(),
                        ),
                    );
                    self.terminate_tree();
                    break TurnEnd::Failed {
                        kind: EngineErrorKind::Io,
                    };
                }
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                    if stdout_eof && stderr_eof {
                        // Fast-exiting processes often close both pipes before the next
                        // try_wait poll. Keep polling the process instead of mistaking that
                        // normal race for a pipe failure.
                        thread::sleep(POLL_INTERVAL);
                        continue;
                    }
                    self.emit_error(
                        EngineErrorKind::Io,
                        "process pipe readers stopped early".to_string(),
                    );
                    self.terminate_tree();
                    break TurnEnd::Failed {
                        kind: EngineErrorKind::Io,
                    };
                }
            }
        };

        self.finish(end);
    }

    fn turn_was_dropped(&self) -> bool {
        self.event_probe.is_closed() || Arc::strong_count(&self.control.shared) == 1
    }

    fn terminate_tree(&mut self) {
        let _ = self.child.terminate_tree(self.timeouts.kill_grace);
    }

    fn emit_events(&self, events: Vec<EngineEvent>) {
        for event in events {
            // The runner owns the terminal transition; parser output is stream content only.
            if matches!(event, EngineEvent::Exited { .. }) {
                continue;
            }
            if self.event_tx.send(event).is_err() {
                return;
            }
        }
    }

    fn emit_error(&self, kind: EngineErrorKind, message: String) {
        let _ = self.event_tx.send(EngineEvent::Error {
            kind,
            message,
            recoverable: false,
        });
    }

    fn stderr_tail(&self) -> Vec<u8> {
        self.stderr_ring
            .lock()
            .map(|ring| ring.iter().copied().collect())
            .unwrap_or_default()
    }

    fn with_stderr_context(&self, message: String, tail: &[u8]) -> String {
        if tail.is_empty() {
            return message;
        }
        let tail = String::from_utf8_lossy(tail);
        let tail: String = tail.chars().take(500).collect();
        format!("{message}; stderr tail: {tail}")
    }

    fn finish(self, end: TurnEnd) {
        let Supervisor {
            control,
            event_tx,
            completion_tx,
            stdin_close,
            mut threads,
            ..
        } = self;
        control.set_phase(crate::backend::TurnPhase::Ended(end));
        let _ = event_tx.send(EngineEvent::Exited { outcome: end });
        let _ = completion_tx.send(Ok(end));
        drop(stdin_close);
        for thread in threads.drain(..) {
            let _ = thread.join();
        }
    }
}
