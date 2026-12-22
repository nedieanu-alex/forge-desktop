//! Daemon-owned terminal PTYs. The ring is the durable terminal state while the daemon lives;
//! UI clients replay raw bytes and parse them locally.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use forge_core::ipc_term::{TermExit, TermId, TermInfo, TermKind, TermSize, TermSpec};
use forge_core::surface::ordinary::Shell;
use forge_core::{NewEvent, Topic};
use forge_paths::PathsError;
use forge_paths::fence::ProcessFence;
use forge_paths::os::{
    ProcessSpec, StdioMode, TerminalChild, TerminalMaster, TerminalPtySize, TreeGuard,
    spawn_in_terminal_pty,
};
use forge_paths::project::ProjectDirs;
use tokio::sync::mpsc;

use crate::BusyCounter;
use crate::hub::EventHub;

pub const TERMINAL_RING_BYTES: usize = 4 * 1024 * 1024;
const READ_CHUNK: usize = 16 * 1024;
const SUBSCRIPTION_CHUNKS: usize = 128;
const BUSY_POLL: Duration = Duration::from_millis(100);
const CLOSE_GRACE: Duration = Duration::from_millis(200);
/// Colour policy inherited from the process that launched Forge must not override what the
/// interactive terminal itself reports through `TERM` and `COLORTERM`.
const INHERITED_COLOUR_POLICY_VARS: &[&str] =
    &["NO_COLOR", "CLICOLOR", "CLICOLOR_FORCE", "CARGO_TERM_COLOR"];

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("bad input: {0}")]
    BadInput(String),
    #[error("terminal not found")]
    NoSuchTerminal,
    #[error("paths: {0}")]
    Paths(#[from] PathsError),
    #[error("pty: {0}")]
    Pty(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct TermChunk {
    pub seq: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TermSnapshot {
    /// Absolute byte sequence immediately after `data`.
    pub next_seq: u64,
    /// Replay bytes. After a ring wrap the first byte is an injected ANSI reset.
    pub data: Vec<u8>,
}

/// One terminal subscription. Receiving `None` means the UI dropped or the terminal closed;
/// subscribe again to get a fresh atomic snapshot.
pub struct TermSubscription {
    pub snapshot: TermSnapshot,
    pub receiver: mpsc::Receiver<TermChunk>,
}

#[derive(Debug)]
pub(crate) struct ByteRing {
    cap: usize,
    bytes: std::collections::VecDeque<u8>,
    start_seq: u64,
    end_seq: u64,
    truncated: bool,
}

impl ByteRing {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            bytes: std::collections::VecDeque::new(),
            start_seq: 0,
            end_seq: 0,
            truncated: false,
        }
    }

    fn write(&mut self, bytes: &[u8]) -> u64 {
        let first = self.end_seq;
        self.bytes.extend(bytes.iter().copied());
        self.end_seq = self
            .end_seq
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        while self.bytes.len() > self.cap {
            self.bytes.pop_front();
            self.start_seq = self.start_seq.saturating_add(1);
            self.truncated = true;
        }
        first
    }

    fn snapshot(&self) -> TermSnapshot {
        let mut bytes: Vec<u8> = self.bytes.iter().copied().collect();
        if self.truncated {
            if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') {
                bytes.drain(..=newline);
            }
            bytes.splice(..0, b"\x1b[0m".iter().copied());
        }
        TermSnapshot {
            next_seq: self.end_seq,
            data: bytes,
        }
    }
}

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

struct TerminalEntry {
    project: forge_core::ProjectId,
    kind: TermKind,
    cwd: PathBuf,
    shell: PathBuf,
    size: TermSize,
    writer: SharedWriter,
    master: TerminalMaster,
    tree: Arc<Mutex<TreeGuard>>,
    ring: ByteRing,
    subscribers: Vec<mpsc::Sender<TermChunk>>,
    running: bool,
    exit: Option<TermExit>,
    opened_by: Option<forge_core::SessionId>,
    at_prompt: bool,
}

struct Inner {
    next_id: u64,
    terminals: HashMap<TermId, TerminalEntry>,
}

fn ensure_inside(root: &Path, cwd: &Path) -> Result<(), TerminalError> {
    let real_root = root.canonicalize().map_err(|err| {
        TerminalError::BadInput(format!(
            "project folder {} is unreadable: {err}",
            root.display()
        ))
    })?;
    let real_cwd = cwd.canonicalize().map_err(|err| {
        TerminalError::BadInput(format!(
            "working folder {} does not exist or is unreadable: {err}",
            cwd.display()
        ))
    })?;
    if real_cwd.starts_with(&real_root) {
        Ok(())
    } else {
        Err(TerminalError::BadInput(format!(
            "working folder {} resolves outside the project; use a folder that really lives inside it",
            cwd.display()
        )))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
pub struct Terminals {
    inner: Arc<Mutex<Inner>>,
    busy: BusyCounter,
    hub: Arc<EventHub>,
}

impl Terminals {
    /// A terminal service whose running commands hold `busy` and whose exits are lifecycle events.
    pub fn new(busy: BusyCounter, hub: Arc<EventHub>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                next_id: 1,
                terminals: HashMap::new(),
            })),
            busy,
            hub,
        }
    }

    /// Open a shell or shell command through the project fence inside its kill tree.
    pub fn open(
        &self,
        spec: TermSpec,
        shell_override: Option<&str>,
    ) -> Result<TermInfo, TerminalError> {
        self.open_within(spec, shell_override, None)
    }

    pub fn open_within(
        &self,
        spec: TermSpec,
        shell_override: Option<&str>,
        confine: Option<&Path>,
    ) -> Result<TermInfo, TerminalError> {
        if let Some(root) = confine {
            ensure_inside(root, &spec.cwd)?;
        }
        let size =
            TermSize::new(spec.size.cols, spec.size.rows).map_err(TerminalError::BadInput)?;
        if let Some(command) = &spec.command
            && command.trim().is_empty()
        {
            return Err(TerminalError::BadInput("command must not be empty".into()));
        }
        let project = ProjectDirs::open(&spec.cwd)?;
        let fence = ProcessFence::for_project(&project)?;
        let shell = resolve_shell(shell_override)?;

        let args = if let Some(line) = &spec.command {
            shell_command_args(&shell, line)
        } else if cfg!(target_os = "macos")
            && shell.file_name().and_then(OsStr::to_str) == Some("zsh")
        {
            vec![OsString::from("-l")]
        } else {
            Vec::new()
        };
        let mut env_overrides = vec![
            (OsString::from("TERM"), OsString::from("xterm-256color")),
            (OsString::from("COLORTERM"), OsString::from("truecolor")),
        ];
        env_overrides.extend(
            fence
                .vars()
                .iter()
                .map(|(name, dir)| (OsString::from(*name), dir.as_os_str().to_os_string())),
        );
        let process = ProcessSpec {
            program: shell.as_os_str().to_os_string(),
            args,
            env_removals: INHERITED_COLOUR_POLICY_VARS
                .iter()
                .map(|name| OsString::from(*name))
                .collect(),
            env_overrides,
            cwd: spec.cwd.clone(),
            stdin: StdioMode::Null,
            stdout: StdioMode::Null,
            stderr: StdioMode::Null,
        };
        let spawned = spawn_in_terminal_pty(
            &process,
            TerminalPtySize {
                rows: size.rows,
                cols: size.cols,
            },
        )
        .map_err(|err| TerminalError::Pty(err.to_string()))?;
        let (mut master, child, tree) = spawned.into_parts();
        let reader = master
            .try_clone_reader()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        let writer = master
            .take_writer()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;

        let mut inner = lock(&self.inner);
        let id = TermId(inner.next_id);
        inner.next_id = inner.next_id.saturating_add(1);
        let entry = TerminalEntry {
            project: spec.project,
            kind: spec.kind,
            cwd: spec.cwd.clone(),
            shell: shell.clone(),
            size,
            writer: Arc::new(Mutex::new(writer)),
            master,
            tree: Arc::new(Mutex::new(tree)),
            ring: ByteRing::new(TERMINAL_RING_BYTES),
            subscribers: Vec::new(),
            running: false,
            exit: None,
            opened_by: spec.opened_by,
            at_prompt: spec.kind == TermKind::Shell && spec.command.is_none(),
        };
        inner.terminals.insert(id, entry);
        drop(inner);

        spawn_reader(id, Arc::clone(&self.inner), reader);
        spawn_monitor(
            id,
            Arc::clone(&self.inner),
            child,
            self.busy.clone(),
            Arc::clone(&self.hub),
        );
        self.state(id)
    }

    pub fn close_all(&self) {
        let entries = {
            let mut inner = lock(&self.inner);
            inner
                .terminals
                .drain()
                .map(|(_, entry)| entry)
                .collect::<Vec<_>>()
        };
        for entry in entries {
            let mut tree = lock(&entry.tree);
            let _ = tree.terminate_tree(CLOSE_GRACE);
            drop(tree);
            drop(entry);
        }
    }

    /// Close a terminal and kill its process tree. Repeating a close is a no-op.
    pub fn close(&self, id: TermId) -> Result<(), TerminalError> {
        let entry = lock(&self.inner).terminals.remove(&id);
        let Some(entry) = entry else {
            return Ok(());
        };
        thread::Builder::new()
            .name(format!("forge-term-close-{}", id.0))
            .spawn(move || {
                let mut tree = lock(&entry.tree);
                let _ = tree.terminate_tree(CLOSE_GRACE);
                drop(tree);
                drop(entry);
            })
            .map_err(TerminalError::Io)?;
        Ok(())
    }

    pub fn list(&self, project: forge_core::ProjectId) -> Vec<TermInfo> {
        lock(&self.inner)
            .terminals
            .iter()
            .filter(|(_, entry)| entry.project == project)
            .map(|(id, entry)| info_of(*id, entry))
            .collect()
    }

    pub fn input(&self, id: TermId, bytes: &[u8]) -> Result<(), TerminalError> {
        let writer = self.writer(id)?;
        let mut writer = lock(&writer);
        if !is_terminal_answer(bytes)
            && let Some(entry) = lock(&self.inner).terminals.get_mut(&id)
        {
            entry.at_prompt = false;
        }
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }

    pub fn at_prompt(&self, id: TermId) -> bool {
        lock(&self.inner)
            .terminals
            .get(&id)
            .is_some_and(|entry| entry.at_prompt && entry.exit.is_none())
    }

    pub fn type_line(
        &self,
        id: TermId,
        bytes: &[u8],
        leaves_a_prompt: bool,
    ) -> Result<bool, TerminalError> {
        let writer = self.writer(id)?;
        let mut writer = lock(&writer);
        {
            let mut inner = lock(&self.inner);
            let entry = inner
                .terminals
                .get_mut(&id)
                .ok_or(TerminalError::NoSuchTerminal)?;
            if !entry.at_prompt || entry.exit.is_some() {
                return Ok(false);
            }
            entry.at_prompt = leaves_a_prompt;
        }
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(true)
    }

    fn writer(&self, id: TermId) -> Result<SharedWriter, TerminalError> {
        lock(&self.inner)
            .terminals
            .get(&id)
            .map(|entry| Arc::clone(&entry.writer))
            .ok_or(TerminalError::NoSuchTerminal)
    }

    pub fn resize(&self, id: TermId, size: TermSize) -> Result<(), TerminalError> {
        let size = TermSize::new(size.cols, size.rows).map_err(TerminalError::BadInput)?;
        let mut inner = lock(&self.inner);
        let entry = inner
            .terminals
            .get_mut(&id)
            .ok_or(TerminalError::NoSuchTerminal)?;
        entry
            .master
            .resize(TerminalPtySize {
                rows: size.rows,
                cols: size.cols,
            })
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        entry.size = size;
        Ok(())
    }

    pub fn snapshot(&self, id: TermId) -> Result<TermSnapshot, TerminalError> {
        lock(&self.inner)
            .terminals
            .get(&id)
            .map(|entry| entry.ring.snapshot())
            .ok_or(TerminalError::NoSuchTerminal)
    }

    /// Atomically copy the ring and register the subscriber, so replay-then-live has no gap
    /// and no duplicate.
    pub fn subscribe(&self, id: TermId) -> Result<TermSubscription, TerminalError> {
        let (tx, receiver) = mpsc::channel(SUBSCRIPTION_CHUNKS);
        let mut inner = lock(&self.inner);
        let entry = inner
            .terminals
            .get_mut(&id)
            .ok_or(TerminalError::NoSuchTerminal)?;
        let snapshot = entry.ring.snapshot();
        entry.subscribers.push(tx);
        Ok(TermSubscription { snapshot, receiver })
    }

    pub fn state(&self, id: TermId) -> Result<TermInfo, TerminalError> {
        lock(&self.inner)
            .terminals
            .get(&id)
            .map(|entry| info_of(id, entry))
            .ok_or(TerminalError::NoSuchTerminal)
    }
}

fn is_terminal_answer(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some(after) = rest.strip_prefix(b"\x1b[") else {
            return false;
        };
        let body = after
            .iter()
            .position(|byte| !matches!(byte, b'0'..=b'9' | b';' | b'?' | b'>'))
            .unwrap_or(after.len());
        match after.get(body) {
            Some(b'R' | b'c' | b'n') if body > 0 => {}
            Some(b'I' | b'O') if body == 0 => {}
            _ => return false,
        }
        rest = &after[body + 1..];
    }
    true
}

pub(crate) fn shell_language(shell: &Path) -> Option<Shell> {
    let name = shell.file_stem()?.to_str()?.to_ascii_lowercase();
    match name.as_str() {
        "pwsh" | "powershell" if cfg!(windows) => Some(Shell::PowerShell),
        "bash" | "dash" | "sh" | "zsh" if cfg!(unix) => Some(Shell::Bash),
        _ => None,
    }
}

fn info_of(id: TermId, entry: &TerminalEntry) -> TermInfo {
    TermInfo {
        id,
        project: entry.project,
        kind: entry.kind,
        cwd: entry.cwd.clone(),
        shell: entry.shell.clone(),
        size: entry.size,
        running: entry.running,
        exit: entry.exit.clone(),
        opened_by: entry.opened_by,
    }
}

fn spawn_reader(id: TermId, inner: Arc<Mutex<Inner>>, mut reader: Box<dyn Read + Send>) {
    thread::Builder::new()
        .name(format!("forge-term-read-{}", id.0))
        .spawn(move || {
            let mut buf = [0u8; READ_CHUNK];
            loop {
                let read = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(_) => break,
                };
                let sends = {
                    let mut inner = lock(&inner);
                    let Some(entry) = inner.terminals.get_mut(&id) else {
                        break;
                    };
                    let seq = entry.ring.write(&buf[..read]);
                    entry
                        .subscribers
                        .iter()
                        .map(|tx| {
                            (
                                tx.clone(),
                                TermChunk {
                                    seq,
                                    data: buf[..read].to_vec(),
                                },
                            )
                        })
                        .collect::<Vec<_>>()
                };
                for (tx, chunk) in sends {
                    if tx.try_send(chunk).is_err() {
                        let mut inner = lock(&inner);
                        if let Some(entry) = inner.terminals.get_mut(&id) {
                            entry.subscribers.retain(|sender| !sender.same_channel(&tx));
                        }
                    }
                }
            }
        })
        .map_err(|err| tracing::warn!(%err, "terminal reader thread failed to start"))
        .ok();
}

fn spawn_monitor(
    id: TermId,
    inner: Arc<Mutex<Inner>>,
    mut child: TerminalChild,
    busy: BusyCounter,
    hub: Arc<EventHub>,
) {
    let runtime = tokio::runtime::Handle::try_current().ok();
    thread::Builder::new()
        .name(format!("forge-term-wait-{}", id.0))
        .spawn(move || {
            let mut busy_guard = None;
            let exit = loop {
                let tree = {
                    let inner = lock(&inner);
                    inner
                        .terminals
                        .get(&id)
                        .map(|entry| Arc::clone(&entry.tree))
                };
                let Some(tree) = tree else {
                    break None;
                };
                let running = lock(&tree).active_processes() > 1;
                if running && busy_guard.is_none() {
                    busy_guard = Some(busy.guard());
                } else if !running && busy_guard.is_some() {
                    busy_guard = None;
                }
                {
                    let mut inner = lock(&inner);
                    if let Some(entry) = inner.terminals.get_mut(&id) {
                        entry.running = running;
                    }
                }
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let exit = TermExit {
                            code: Some(status.code),
                            signal: status.signal,
                        };
                        break Some(exit);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        break Some(TermExit {
                            code: None,
                            signal: None,
                        });
                    }
                }
                thread::sleep(BUSY_POLL);
            };
            if let Some(exit) = &exit {
                let topic = {
                    let mut guard = lock(&inner);
                    if let Some(entry) = guard.terminals.get_mut(&id) {
                        entry.exit = Some(exit.clone());
                        entry.running = false;
                        Some(Topic::project(entry.project))
                    } else {
                        None
                    }
                };
                drop(busy_guard);
                if let (Some(runtime), Some(topic)) = (runtime, topic) {
                    let hub = Arc::clone(&hub);
                    let exit = exit.clone();
                    runtime.spawn(async move {
                        let event = NewEvent {
                            topic,
                            kind: "term.exited".into(),
                            payload: serde_json::json!({
                                "terminal": id,
                                "exit": exit,
                            }),
                        };
                        if let Err(err) = hub.publish(event).await {
                            tracing::warn!(%err, "terminal exit event failed");
                        }
                    });
                }
            }
        })
        .map_err(|err| tracing::warn!(%err, "terminal monitor thread failed to start"))
        .ok();
}

fn executable_exists(path: &Path) -> bool {
    path.is_file()
}

fn find_on_path(program: &OsStr) -> Option<PathBuf> {
    let direct = PathBuf::from(program);
    if direct.components().count() > 1 {
        return executable_exists(&direct).then_some(direct);
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if executable_exists(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        if candidate.extension().is_none() {
            let exe = candidate.with_extension("exe");
            if executable_exists(&exe) {
                return Some(exe);
            }
        }
    }
    None
}

pub(crate) fn resolve_shell(shell_override: Option<&str>) -> Result<PathBuf, TerminalError> {
    if let Some(shell) = shell_override.filter(|shell| !shell.trim().is_empty()) {
        return find_on_path(OsStr::new(shell))
            .ok_or_else(|| TerminalError::Pty(format!("terminal shell not found: {shell}")));
    }
    #[cfg(windows)]
    {
        for candidate in ["pwsh.exe", "powershell.exe"] {
            if let Some(path) = find_on_path(OsStr::new(candidate)) {
                return Ok(path);
            }
        }
        if let Some(comspec) = std::env::var_os("ComSpec") {
            let path = PathBuf::from(comspec);
            if executable_exists(&path) {
                return Ok(path);
            }
        }
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
        let cmd = PathBuf::from(root).join("System32").join("cmd.exe");
        if executable_exists(&cmd) {
            return Ok(cmd);
        }
    }
    #[cfg(unix)]
    {
        if let Some(shell) = std::env::var_os("SHELL") {
            let path = PathBuf::from(shell);
            if executable_exists(&path) {
                return Ok(path);
            }
        }
        for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
            let path = PathBuf::from(candidate);
            if executable_exists(&path) {
                return Ok(path);
            }
        }
    }
    Err(TerminalError::Pty("no terminal shell found".into()))
}

fn shell_command_args(shell: &Path, line: &str) -> Vec<OsString> {
    let name = shell
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(windows)]
    {
        if name == "cmd.exe" {
            return vec![
                OsString::from("/d"),
                OsString::from("/c"),
                OsString::from(line),
            ];
        }
        vec![
            OsString::from("-NoProfile"),
            OsString::from("-Command"),
            OsString::from(line),
        ]
    }
    #[cfg(unix)]
    {
        let _ = name;
        vec![OsString::from("-lc"), OsString::from(line)]
    }
}
