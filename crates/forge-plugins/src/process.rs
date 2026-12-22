use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_core::ipc_plugins::PluginId;
use forge_paths::PluginDirs;
use forge_paths::fence::ProcessFence;
use forge_paths::os::{ContainedChild, spawn_in_process_tree};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

use crate::PluginError;
use crate::log::PluginLog;

pub const STDERR_RING_BYTES: usize = 64 * 1024;
const PIPE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRequest {
    pub plugin: PluginId,
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub trait ChildHandle: Send {
    fn terminate(&mut self, grace: Duration);
}

pub struct PluginIo {
    pub stdin: Box<dyn AsyncWrite + Send + Unpin>,
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    pub stderr: Box<dyn AsyncRead + Send + Unpin>,
    pub child: Option<Box<dyn ChildHandle>>,
}

pub trait Spawner: Send + Sync {
    fn spawn(&self, request: &SpawnRequest) -> Result<PluginIo, PluginError>;
}

#[derive(Debug, Clone)]
pub struct FenceSpawner {
    dirs: PluginDirs,
}

impl FenceSpawner {
    pub fn new(dirs: PluginDirs) -> Self {
        FenceSpawner { dirs }
    }
}

struct FencedChild(ContainedChild);

impl ChildHandle for FencedChild {
    fn terminate(&mut self, grace: Duration) {
        let _ = self.0.terminate_tree(grace);
    }
}

fn start_thread(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), PluginError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(|_| ())
        .map_err(PluginError::Io)
}

fn pipe_out(
    handle: &tokio::runtime::Handle,
    name: &str,
    mut file: impl Read + Send + 'static,
) -> Result<Box<dyn AsyncRead + Send + Unpin>, PluginError> {
    let (ours, mut theirs) = tokio::io::duplex(PIPE_BYTES);
    let handle = handle.clone();
    start_thread(name, move || {
        let mut buf = vec![0u8; PIPE_BYTES];
        loop {
            let n = match file.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let chunk = buf.get(..n).unwrap_or_default();
            if handle.block_on(theirs.write_all(chunk)).is_err() {
                break;
            }
        }
    })?;
    Ok(Box::new(ours))
}

fn pipe_in(
    handle: &tokio::runtime::Handle,
    name: &str,
    mut file: impl Write + Send + 'static,
) -> Result<Box<dyn AsyncWrite + Send + Unpin>, PluginError> {
    let (ours, mut theirs) = tokio::io::duplex(PIPE_BYTES);
    let handle = handle.clone();
    start_thread(name, move || {
        let mut buf = vec![0u8; PIPE_BYTES];
        loop {
            let n = match handle.block_on(theirs.read(&mut buf)) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let chunk = buf.get(..n).unwrap_or_default();
            if file.write_all(chunk).and_then(|()| file.flush()).is_err() {
                break;
            }
        }
    })?;
    Ok(Box::new(ours))
}

impl Spawner for FenceSpawner {
    fn spawn(&self, request: &SpawnRequest) -> Result<PluginIo, PluginError> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|err| PluginError::Unavailable(err.to_string()))?;
        let fence = ProcessFence::for_plugin(&self.dirs, request.plugin.as_str())
            .map_err(|err| PluginError::Unavailable(err.to_string()))?;
        let spec = fence.process_spec(&request.program, &request.args);
        let mut child = spawn_in_process_tree(&spec)?;
        let missing = || PluginError::Unavailable("the plugin's pipes did not open".to_owned());
        let stdin = child.take_stdin().ok_or_else(missing)?;
        let stdout = child.take_stdout().ok_or_else(missing)?;
        let stderr = child.take_stderr().ok_or_else(missing)?;
        let name = request.plugin.as_str();
        Ok(PluginIo {
            stdin: pipe_in(&handle, &format!("plugin-{name}-stdin"), stdin)?,
            stdout: pipe_out(&handle, &format!("plugin-{name}-stdout"), stdout)?,
            stderr: pipe_out(&handle, &format!("plugin-{name}-stderr"), stderr)?,
            child: Some(Box::new(FencedChild(child))),
        })
    }
}

#[derive(Debug)]
pub struct StderrRing {
    bytes: Mutex<VecDeque<u8>>,
    done: watch::Sender<bool>,
}

impl Default for StderrRing {
    fn default() -> Self {
        StderrRing {
            bytes: Mutex::new(VecDeque::new()),
            done: watch::channel(false).0,
        }
    }
}

impl StderrRing {
    pub fn push(&self, chunk: &[u8]) {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        bytes.extend(chunk.iter().copied());
        let over = bytes.len().saturating_sub(STDERR_RING_BYTES);
        bytes.drain(..over);
    }

    pub fn tail(&self, max_chars: usize) -> String {
        let bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        let text = String::from_utf8_lossy(&bytes.iter().copied().collect::<Vec<u8>>())
            .trim()
            .to_owned();
        let count = text.chars().count();
        text.chars().skip(count.saturating_sub(max_chars)).collect()
    }

    pub fn finish(&self) {
        self.done.send_replace(true);
    }

    pub async fn finished(&self, within: Duration) {
        let mut rx = self.done.subscribe();
        let _ = tokio::time::timeout(within, rx.wait_for(|done| *done)).await;
    }
}

pub async fn drain_stderr(
    mut reader: Box<dyn AsyncRead + Send + Unpin>,
    ring: Arc<StderrRing>,
    log: Option<Arc<PluginLog>>,
) {
    let mut chunk = vec![0u8; 8 * 1024];
    let mut line: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let part = chunk.get(..n).unwrap_or_default();
        ring.push(part);
        if let Some(log) = &log {
            for byte in part {
                if *byte == b'\n' {
                    let _ = log.write("stderr", String::from_utf8_lossy(&line).trim_end());
                    line.clear();
                } else if line.len() < 4096 {
                    line.push(*byte);
                }
            }
        }
    }
    if let Some(log) = &log
        && !line.is_empty()
    {
        let _ = log.write("stderr", String::from_utf8_lossy(&line).trim_end());
    }
    ring.finish();
}
