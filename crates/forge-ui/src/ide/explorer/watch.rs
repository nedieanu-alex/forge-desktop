//! The local Explorer filesystem backend: directory polling only. Git badges now come
//! from daemon repo IPC through the source-control panel, so this worker never runs git.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use super::badges::GitBadge;
use super::tree::{DEFAULT_DIR_CAP, DirListing, scan_dir};

#[derive(Debug)]
pub enum ExplorerCommand {
    SetRoot(PathBuf),
    Scan { dir: PathBuf, cap: usize },
    Watch(BTreeSet<PathBuf>),
    Shutdown,
}

#[derive(Debug)]
pub enum ExplorerUpdate {
    Dir {
        dir: PathBuf,
        listing: DirListing,
        modified: Option<SystemTime>,
    },
    GitStatus {
        badges: BTreeMap<String, GitBadge>,
    },
}

pub struct ExplorerWorker {
    tx: Sender<ExplorerCommand>,
    thread: Option<JoinHandle<()>>,
}

impl ExplorerWorker {
    pub fn start(
        poll_interval: Duration,
        repaint: Option<egui::Context>,
    ) -> (Self, Receiver<ExplorerUpdate>) {
        let (command_tx, command_rx) = channel();
        let (update_tx, update_rx) = channel();
        let thread = std::thread::Builder::new()
            .name("forge-explorer".into())
            .spawn(move || worker_loop(command_rx, update_tx, poll_interval, repaint))
            .ok();
        (
            Self {
                tx: command_tx,
                thread,
            },
            update_rx,
        )
    }

    pub fn send(&self, command: ExplorerCommand) {
        let _ = self.tx.send(command);
    }
}

impl Drop for ExplorerWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(ExplorerCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

struct WorkerState {
    root: Option<PathBuf>,
    watched: BTreeSet<PathBuf>,
    mtimes: BTreeMap<PathBuf, Option<SystemTime>>,
    scan_now: BTreeMap<PathBuf, usize>,
    caps: BTreeMap<PathBuf, usize>,
}

impl WorkerState {
    fn scan_due(&self) -> Vec<(PathBuf, usize)> {
        let mut due: Vec<(PathBuf, usize)> = self
            .scan_now
            .iter()
            .map(|(dir, cap)| (dir.clone(), *cap))
            .collect();
        for dir in &self.watched {
            let now = dir_mtime(dir);
            let old = self.mtimes.get(dir).copied().flatten();
            if old != now && !due.iter().any(|(due_dir, _)| due_dir == dir) {
                let cap = self.caps.get(dir).copied().unwrap_or(DEFAULT_DIR_CAP);
                due.push((dir.clone(), cap));
            }
        }
        due.sort();
        due
    }
}

fn worker_loop(
    rx: Receiver<ExplorerCommand>,
    tx: Sender<ExplorerUpdate>,
    poll_interval: Duration,
    repaint: Option<egui::Context>,
) {
    let mut state = WorkerState {
        root: None,
        watched: BTreeSet::new(),
        mtimes: BTreeMap::new(),
        scan_now: BTreeMap::new(),
        caps: BTreeMap::new(),
    };
    loop {
        match rx.recv_timeout(poll_interval) {
            Ok(ExplorerCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(ExplorerCommand::SetRoot(root)) => {
                state.root = Some(root.clone());
                state.watched.clear();
                state.mtimes.clear();
                state.scan_now.clear();
                state.caps.clear();
                state.watched.insert(root.clone());
                state.scan_now.insert(root, DEFAULT_DIR_CAP);
            }
            Ok(ExplorerCommand::Scan { dir, cap }) => {
                state.caps.insert(dir.clone(), cap);
                state.scan_now.insert(dir, cap);
            }
            Ok(ExplorerCommand::Watch(dirs)) => {
                state.watched = dirs;
                state.mtimes.retain(|dir, _| state.watched.contains(dir));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }

        let Some(root) = state.root.clone() else {
            continue;
        };
        let mut emitted = false;
        for (dir, cap) in state.scan_due() {
            let listing = scan_dir(&root, &dir, cap);
            let modified = dir_mtime(&dir);
            state.mtimes.insert(dir.clone(), modified);
            if tx
                .send(ExplorerUpdate::Dir {
                    dir,
                    listing,
                    modified,
                })
                .is_err()
            {
                return;
            }
            emitted = true;
        }
        state.scan_now.clear();
        if emitted && let Some(ctx) = &repaint {
            ctx.request_repaint();
        }
    }
}
