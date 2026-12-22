use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_paths::fence::ProcessFence;
use forge_paths::os::{ContainedChild, ProcessExit, ProcessSpec, StdioMode, spawn_in_process_tree};
use tokio::sync::{mpsc, watch};

use crate::model::Cmd;
use crate::redact::{Redactor, cap_head};
use crate::runner::{LogSink, StepResult};

pub const READ_MAX: usize = 4 * 1024 * 1024;
pub const NOTE_LINE_MAX: usize = 300;
pub const SSH_MISSING: &str = "ssh is not installed on this PC, and Forge never installs it; install the OpenSSH client (Windows: Settings › System › Optional features), then run the workflow again";

const CHUNK: usize = 8 * 1024;
const POLL: Duration = Duration::from_millis(40);
const KILL_GRACE: Duration = Duration::from_secs(2);
const DRAIN: Duration = Duration::from_secs(3);
const CARRY_MAX: usize = 16 * 1024;

#[derive(Debug)]
pub struct ProcessRun {
    pub spec: ProcessSpec,
    pub timeout: Duration,
    pub redact: Redactor,
    pub scratch: Option<PathBuf>,
}

pub fn resolve_cwd(root: &Path, cwd: Option<&str>) -> Result<PathBuf, String> {
    let Some(cwd) = cwd.filter(|cwd| !cwd.trim().is_empty() && *cwd != ".") else {
        return Ok(root.to_path_buf());
    };
    let rel = Path::new(cwd);
    let plain = rel
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !plain {
        return Err(format!(
            "cwd `{cwd}` must be a folder inside the project, written relative to its root"
        ));
    }
    let joined = root.join(rel);
    let (Ok(real_root), Ok(real)) = (root.canonicalize(), joined.canonicalize()) else {
        return Err(format!("cwd `{cwd}` does not exist in the project"));
    };
    if !real.starts_with(&real_root) || !real.is_dir() {
        return Err(format!(
            "cwd `{cwd}` leads outside the project or is not a folder"
        ));
    }
    Ok(joined)
}

fn inherited_forge_names() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            name.to_str()
                .is_some_and(|text| text.len() > 6 && text[..6].eq_ignore_ascii_case("FORGE_"))
        })
        .collect()
}

fn finish_spec(
    fence: &ProcessFence,
    program: impl AsRef<OsStr>,
    args: Vec<OsString>,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
) -> ProcessSpec {
    let mut spec = fence.process_spec(program, args);
    spec.cwd = cwd;
    spec.stdin = StdioMode::Null;
    spec.env_removals.extend(inherited_forge_names());
    spec.env_overrides.extend(env);
    spec
}

#[cfg(windows)]
fn shell_script(fence: &ProcessFence, text: &str) -> Result<PathBuf, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = fence
        .vars()
        .iter()
        .find(|(name, _)| *name == "TEMP")
        .map(|(_, dir)| dir.clone())
        .ok_or_else(|| "the fence has no TEMP folder".to_owned())?;
    let path = dir.join(format!(
        "forge-step-{}-{}.cmd",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let body = format!(
        "@echo off\r\n{}\r\n",
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    );
    std::fs::write(&path, body)
        .map_err(|err| format!("the shell script could not be written: {err}"))?;
    Ok(path)
}

pub fn command_spec(
    fence: &ProcessFence,
    cmd: &Cmd,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
) -> Result<(ProcessSpec, Option<PathBuf>), String> {
    match cmd {
        Cmd::Argv(argv) => {
            let Some((program, args)) = argv.split_first() else {
                return Err("run names no program".to_owned());
            };
            if program.trim().is_empty() {
                return Err("run names no program".to_owned());
            }
            let args = args.iter().map(OsString::from).collect();
            Ok((finish_spec(fence, program, args, cwd, env), None))
        }
        Cmd::Shell(text) => {
            if text.trim().is_empty() {
                return Err("shell is empty".to_owned());
            }
            if text.contains('\0') {
                return Err("shell holds a NUL character".to_owned());
            }
            #[cfg(windows)]
            {
                let script = shell_script(fence, text)?;
                let args = vec![
                    OsString::from("/D"),
                    OsString::from("/C"),
                    OsString::from("call"),
                    script.clone().into_os_string(),
                ];
                Ok((finish_spec(fence, "cmd.exe", args, cwd, env), Some(script)))
            }
            #[cfg(not(windows))]
            {
                let args = vec![OsString::from("-c"), OsString::from(text)];
                Ok((finish_spec(fence, "/bin/sh", args, cwd, env), None))
            }
        }
    }
}

pub fn ssh_args(target: &str, command: &str) -> Result<Vec<String>, String> {
    let target_ok = !target.is_empty()
        && target.len() <= 255
        && !target.starts_with('-')
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'));
    if !target_ok {
        return Err(format!(
            "ssh target `{target}` must match [A-Za-z0-9._@-] and not start with -"
        ));
    }
    if command.trim().is_empty() || command.contains(['\0', '\n', '\r']) {
        return Err("the ssh command must be one non-empty line".to_owned());
    }
    Ok([
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=15",
        target,
        "--",
        command,
    ]
    .iter()
    .map(|part| (*part).to_owned())
    .collect())
}

pub fn find_program(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let path = path?;
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_owned()]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

pub fn ssh_spec(
    fence: &ProcessFence,
    target: &str,
    command: &str,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
    path: Option<&OsStr>,
) -> Result<ProcessSpec, String> {
    let args = ssh_args(target, command)?;
    let program = find_program("ssh", path).ok_or_else(|| SSH_MISSING.to_owned())?;
    Ok(finish_spec(
        fence,
        program,
        args.into_iter().map(OsString::from).collect(),
        cwd,
        env,
    ))
}

fn spawn_failure(program: &str, err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        format!("`{program}` was not found on this PC; install it or change the step's command")
    } else {
        format!("`{program}` could not start: {err}")
    }
}

fn spawn_reader(
    mut file: std::fs::File,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    budget: Arc<Mutex<usize>>,
    cut: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut buf = vec![0_u8; CHUNK];
        loop {
            let read = match file.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            let take = {
                let mut left = budget.lock().unwrap_or_else(PoisonError::into_inner);
                let take = (*left).min(read);
                *left -= take;
                take
            };
            if take < read {
                cut.store(true, Ordering::SeqCst);
            }
            if take > 0 && tx.send(buf[..take].to_vec()).is_err() {
                return;
            }
        }
    });
}

struct Output<'a> {
    redact: &'a Redactor,
    log: &'a dyn LogSink,
    carry: Vec<u8>,
    last_line: String,
}

impl Output<'_> {
    fn emit(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let text = self.redact.apply(&String::from_utf8_lossy(bytes));
        if let Some(line) = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
        {
            self.last_line = cap_head(line, NOTE_LINE_MAX).to_owned();
        }
        self.log.append(&text);
    }

    fn push(&mut self, chunk: &[u8]) {
        self.carry.extend_from_slice(chunk);
        if let Some(end) = self.carry.iter().rposition(|b| *b == b'\n') {
            let rest = self.carry.split_off(end + 1);
            let done = std::mem::replace(&mut self.carry, rest);
            self.emit(&done);
        }
        let keep = self.redact.longest().saturating_add(4);
        if self.carry.len() > CARRY_MAX.max(keep.saturating_mul(2)) {
            let mut cut = self.carry.len() - keep;
            while cut > 0
                && self
                    .carry
                    .get(cut)
                    .is_some_and(|b| b & 0b1100_0000 == 0b1000_0000)
            {
                cut -= 1;
            }
            let rest = self.carry.split_off(cut);
            let done = std::mem::replace(&mut self.carry, rest);
            self.emit(&done);
        }
    }

    fn finish(&mut self) {
        let done = std::mem::take(&mut self.carry);
        self.emit(&done);
    }
}

enum Ending {
    Exited(ProcessExit),
    TimedOut,
    Cancelled,
    Lost(String),
}

async fn kill(child: &Arc<Mutex<ContainedChild>>) {
    let child = Arc::clone(child);
    let _ = tokio::task::spawn_blocking(move || {
        let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = child.terminate_tree(KILL_GRACE);
    })
    .await;
}

fn try_wait(child: &Arc<Mutex<ContainedChild>>) -> Result<Option<ProcessExit>, String> {
    child
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .try_wait()
        .map_err(|err| err.to_string())
}

struct Scratch(Option<PathBuf>);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub async fn run_process(
    run: ProcessRun,
    log: &dyn LogSink,
    mut cancel: watch::Receiver<bool>,
) -> StepResult {
    let ProcessRun {
        mut spec,
        timeout,
        redact,
        scratch,
    } = run;
    let _scratch = Scratch(scratch);
    spec.stdin = StdioMode::Null;
    spec.stdout = StdioMode::Pipe;
    spec.stderr = StdioMode::Pipe;
    let program = spec.program.to_string_lossy().into_owned();
    if *cancel.borrow() {
        return StepResult::Stopped;
    }
    let mut contained = match spawn_in_process_tree(&spec) {
        Ok(child) => child,
        Err(err) => {
            return StepResult::Failed {
                note: spawn_failure(&program, &err),
            };
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let budget = Arc::new(Mutex::new(READ_MAX));
    let cut = Arc::new(AtomicBool::new(false));
    for file in [contained.take_stdout(), contained.take_stderr()]
        .into_iter()
        .flatten()
    {
        spawn_reader(file, tx.clone(), Arc::clone(&budget), Arc::clone(&cut));
    }
    drop(tx);
    let child = Arc::new(Mutex::new(contained));
    let mut out = Output {
        redact: &redact,
        log,
        carry: Vec::new(),
        last_line: String::new(),
    };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut open = true;
    let mut watching = true;
    let ending = loop {
        tokio::select! {
            chunk = rx.recv(), if open => match chunk {
                Some(chunk) => out.push(&chunk),
                None => open = false,
            },
            changed = cancel.changed(), if watching => match changed {
                Ok(()) if *cancel.borrow() => break Ending::Cancelled,
                Ok(()) => {}
                Err(_) => watching = false,
            },
            () = tokio::time::sleep(POLL) => {
                match try_wait(&child) {
                    Ok(Some(exit)) => break Ending::Exited(exit),
                    Ok(None) => {}
                    Err(err) => break Ending::Lost(err),
                }
                if tokio::time::Instant::now() >= deadline {
                    break Ending::TimedOut;
                }
            }
        }
    };
    kill(&child).await;
    let drained = tokio::time::timeout(DRAIN, async {
        while let Some(chunk) = rx.recv().await {
            out.push(&chunk);
        }
    })
    .await;
    out.finish();
    if drained.is_err() {
        log.append("\n[output still open after the process ended; stopped reading]\n");
    }
    if cut.load(Ordering::SeqCst) {
        log.append(&format!(
            "\n[output cut at {} MiB]\n",
            READ_MAX / (1024 * 1024)
        ));
    }
    let last = std::mem::take(&mut out.last_line);
    match ending {
        Ending::Cancelled => StepResult::Stopped,
        Ending::TimedOut => StepResult::Failed {
            note: format!(
                "timed out after {}s; the whole process tree was stopped",
                timeout.as_secs()
            ),
        },
        Ending::Lost(err) => StepResult::Failed {
            note: format!("lost track of `{program}`: {err}"),
        },
        Ending::Exited(exit) if exit.code == Some(0) => StepResult::Passed {
            note: if last.is_empty() {
                "exit 0".to_owned()
            } else {
                format!("exit 0 · {last}")
            },
        },
        Ending::Exited(exit) => {
            let code = exit.code.map_or_else(
                || format!("signal {}", exit.signal.unwrap_or_default()),
                |code| format!("exit {code}"),
            );
            StepResult::Failed {
                note: if last.is_empty() {
                    code
                } else {
                    format!("{code} · {last}")
                },
            }
        }
    }
}
