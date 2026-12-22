use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub path: String,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathHit {
    pub start: usize,
    pub end: usize,
    pub file: FileRef,
}

fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')
}

fn plausible(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains("//") {
        return false;
    }
    if path.split('/').any(|part| part.is_empty() || part == "..") {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && (1..=8).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && ext.chars().any(|c| c.is_ascii_alphabetic())
}

fn number(text: &str) -> Option<(u32, usize)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 7 {
        return None;
    }
    Some((text[..digits].parse().ok()?, digits))
}

pub fn find_paths(text: &str) -> Vec<PathHit> {
    let mut hits = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if !is_path_char(c) {
            chars.next();
            continue;
        }
        let mut end = start;
        while let Some(&(at, c)) = chars.peek() {
            if !is_path_char(c) {
                break;
            }
            end = at + c.len_utf8();
            chars.next();
        }
        let run = text[start..end].trim_end_matches('.');
        let end = start + run.len();
        if !plausible(run) {
            continue;
        }
        let mut line = None;
        let mut stop = end;
        if let Some(rest) = text[end..].strip_prefix(':')
            && let Some((first, used)) = number(rest)
        {
            line = Some(first);
            stop = end + 1 + used;
            if let Some(more) = text[stop..].strip_prefix('-')
                && let Some((_, used)) = number(more)
            {
                stop += 1 + used;
            }
            while chars.peek().is_some_and(|&(at, _)| at < stop) {
                chars.next();
            }
        }
        hits.push(PathHit {
            start,
            end: stop,
            file: FileRef {
                path: run.to_owned(),
                line,
            },
        });
    }
    hits
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Checking,
    Exists,
    Missing,
}

#[derive(Debug)]
pub struct PathChecker {
    root: Option<PathBuf>,
    known: HashMap<String, bool>,
    asked: HashSet<String>,
    tx: Sender<(PathBuf, String, bool)>,
    rx: Receiver<(PathBuf, String, bool)>,
}

impl Default for PathChecker {
    fn default() -> Self {
        let (tx, rx) = channel();
        PathChecker {
            root: None,
            known: HashMap::new(),
            asked: HashSet::new(),
            tx,
            rx,
        }
    }
}

impl PathChecker {
    pub fn set_root(&mut self, root: Option<&std::path::Path>) {
        if self.root.as_deref() != root {
            self.root = root.map(std::path::Path::to_path_buf);
            self.known.clear();
            self.asked.clear();
        }
    }

    pub fn has_root(&self) -> bool {
        self.root.is_some()
    }

    pub fn absolute(&self, relative: &str) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(relative))
    }

    fn collect(&mut self) {
        while let Ok((root, path, exists)) = self.rx.try_recv() {
            if self.root.as_deref() == Some(root.as_path()) {
                self.known.insert(path, exists);
            }
        }
    }

    pub fn state(&mut self, ctx: &egui::Context, path: &str) -> FileState {
        self.collect();
        if let Some(exists) = self.known.get(path) {
            return if *exists {
                FileState::Exists
            } else {
                FileState::Missing
            };
        }
        let Some(root) = self.root.clone() else {
            return FileState::Missing;
        };
        if self.asked.insert(path.to_owned()) {
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            let path = path.to_owned();
            std::thread::spawn(move || {
                let exists = root.join(&path).is_file();
                let _ = tx.send((root, path, exists));
                ctx.request_repaint();
            });
        }
        FileState::Checking
    }

    #[doc(hidden)]
    pub fn settle_for_test(&mut self, ctx: &egui::Context, path: &str) -> FileState {
        for _ in 0..200 {
            match self.state(ctx, path) {
                FileState::Checking => std::thread::sleep(std::time::Duration::from_millis(5)),
                done => return done,
            }
        }
        FileState::Checking
    }
}
