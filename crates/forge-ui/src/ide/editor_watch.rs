//! Background disk polling for open editor documents. The UI sends the content hash each
//! buffer was loaded or saved with; the worker reads files off the UI thread and reports
//! only fingerprints that differ from that stamp.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use crate::editor::document::hash_disk_bytes;

const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum EditorWatchCommand {
    SetFiles {
        generation: u64,
        files: Vec<(PathBuf, Option<u64>)>,
    },
    Shutdown,
}

#[derive(Debug)]
pub struct EditorWatchUpdate {
    pub generation: u64,
    pub changed: Vec<(PathBuf, Option<u64>)>,
}

pub struct EditorWatchWorker {
    tx: Sender<EditorWatchCommand>,
    thread: Option<JoinHandle<()>>,
}

impl EditorWatchWorker {
    pub fn start(repaint: egui::Context) -> (Self, Receiver<EditorWatchUpdate>) {
        let (command_tx, command_rx) = channel();
        let (update_tx, update_rx) = channel();
        let thread = std::thread::Builder::new()
            .name("forge-editor-watch".into())
            .spawn(move || worker_loop(command_rx, update_tx, repaint))
            .ok();
        (
            Self {
                tx: command_tx,
                thread,
            },
            update_rx,
        )
    }

    pub fn send(&self, command: EditorWatchCommand) {
        let _ = self.tx.send(command);
    }
}

impl Drop for EditorWatchWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(EditorWatchCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn disk_hash(
    path: &std::path::Path,
    cache: &mut HashMap<PathBuf, (u64, Option<SystemTime>, u64)>,
) -> Option<u64> {
    let metadata = std::fs::metadata(path).ok()?;
    let key = (metadata.len(), metadata.modified().ok());
    if cache
        .get(path)
        .is_some_and(|(len, modified, _)| (*len, *modified) == key)
    {
        return cache.get(path).map(|(_, _, hash)| *hash);
    }
    let bytes = std::fs::read(path).ok()?;
    let hash = hash_disk_bytes(&bytes);
    cache.insert(path.to_path_buf(), (key.0, key.1, hash));
    Some(hash)
}

fn worker_loop(
    rx: Receiver<EditorWatchCommand>,
    tx: Sender<EditorWatchUpdate>,
    repaint: egui::Context,
) {
    let mut generation = 0_u64;
    let mut expected: Vec<(PathBuf, Option<u64>)> = Vec::new();
    let mut emitted: HashMap<PathBuf, Option<u64>> = HashMap::new();
    let mut cache: HashMap<PathBuf, (u64, Option<SystemTime>, u64)> = HashMap::new();
    loop {
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(EditorWatchCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(EditorWatchCommand::SetFiles {
                generation: next,
                files,
            }) => {
                generation = next;
                expected = files;
                emitted.clear();
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if expected.is_empty() {
            continue;
        }
        let mut changed = Vec::new();
        for (path, stamp) in &expected {
            let disk = disk_hash(path, &mut cache);
            if disk == *stamp || emitted.get(path) == Some(&disk) {
                continue;
            }
            emitted.insert(path.clone(), disk);
            changed.push((path.clone(), disk));
        }
        if !changed.is_empty() {
            if tx
                .send(EditorWatchUpdate {
                    generation,
                    changed,
                })
                .is_err()
            {
                return;
            }
            repaint.request_repaint();
        }
    }
}
