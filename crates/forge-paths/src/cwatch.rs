//! The C: watch (Windows) / home watch (macOS): after an agent turn, compare directory
//! listings and modification times of the usual system locations to find entries created
//! meanwhile. Never hashes, never fails: entries it cannot read are skipped and counted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One folder to watch and how many levels below it to list (1 = its direct entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRoot {
    pub path: PathBuf,
    pub depth: u8,
}

#[derive(Debug, Clone, Default)]
pub struct WatchRoots {
    roots: Vec<WatchRoot>,
    excluded: Vec<PathBuf>,
}

impl WatchRoots {
    /// The usual system locations. Windows: `%AppData%` and `%LocalAppData%` two levels,
    /// `%UserProfile%` and `%ProgramData%` one. macOS: `~/Library` two levels, `~/.cache`,
    /// `~/.config`, `~/.local` one. Variables that are not set are skipped.
    pub fn system() -> Self {
        let mut roots = Vec::new();
        let mut add = |var: &str, sub: &str, depth: u8| {
            if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let path = if sub.is_empty() {
                    PathBuf::from(base)
                } else {
                    PathBuf::from(base).join(sub)
                };
                roots.push(WatchRoot { path, depth });
            }
        };
        #[cfg(windows)]
        {
            add("APPDATA", "", 2);
            add("LOCALAPPDATA", "", 2);
            add("USERPROFILE", "", 1);
            add("PROGRAMDATA", "", 1);
        }
        #[cfg(target_os = "macos")]
        {
            add("HOME", "Library", 2);
            add("HOME", ".cache", 1);
            add("HOME", ".config", 1);
            add("HOME", ".local", 1);
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            add("HOME", ".cache", 1);
            add("HOME", ".config", 1);
            add("HOME", ".local", 2);
        }
        WatchRoots::new(roots)
    }

    pub fn new(roots: Vec<WatchRoot>) -> Self {
        WatchRoots {
            roots,
            excluded: Vec::new(),
        }
    }

    /// Leave out these subtrees (the data folder, project folders).
    pub fn excluding(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.excluded.extend(paths);
        self
    }

    fn is_excluded(&self, path: &Path) -> bool {
        self.excluded.iter().any(|ex| path.starts_with(ex))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    is_dir: bool,
    mtime: Option<SystemTime>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    entries: BTreeMap<PathBuf, Entry>,
    skipped: u32,
}

/// List every watched root. A missing root is fine; entries that cannot be read are counted.
pub fn snapshot(roots: &WatchRoots) -> Snapshot {
    let mut snap = Snapshot::default();
    for root in &roots.roots {
        walk(&root.path, root.depth, roots, &mut snap);
    }
    snap
}

fn walk(dir: &Path, depth: u8, roots: &WatchRoots, snap: &mut Snapshot) {
    if depth == 0 {
        return;
    }
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        // A root that does not exist is not an error; anything else we cannot open is counted.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(_) => {
            snap.skipped += 1;
            return;
        }
    };
    for item in read {
        let Ok(item) = item else {
            snap.skipped += 1;
            continue;
        };
        let path = item.path();
        if roots.is_excluded(&path) {
            continue;
        }
        // `DirEntry::metadata` does not follow symlinks, so links are never walked into.
        let Ok(meta) = item.metadata() else {
            snap.skipped += 1;
            continue;
        };
        let is_dir = meta.is_dir();
        snap.entries.insert(
            path.clone(),
            Entry {
                is_dir,
                mtime: meta.modified().ok(),
            },
        );
        if is_dir {
            walk(&path, depth - 1, roots, snap);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Not in the first snapshot, in the second.
    Created,
    /// In both, with a different modification time or kind.
    Modified,
    /// In the first snapshot, not in the second.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

impl Snapshot {
    /// What changed from `self` (before) to `after`, minus anything the noise list explains.
    /// Sorted by path.
    pub fn diff(&self, after: &Snapshot, noise: &Noise) -> Vec<Change> {
        let mut changes = Vec::new();
        for (path, now) in &after.entries {
            let kind = match self.entries.get(path) {
                None => ChangeKind::Created,
                Some(before) if before != now => ChangeKind::Modified,
                Some(_) => continue,
            };
            changes.push(Change {
                path: path.clone(),
                kind,
            });
        }
        for path in self.entries.keys() {
            if !after.entries.contains_key(path) {
                changes.push(Change {
                    path: path.clone(),
                    kind: ChangeKind::Removed,
                });
            }
        }
        changes.retain(|c| !noise.is_noise(&c.path, c.kind));
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        changes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entries (or folders) that could not be read.
    pub fn skipped(&self) -> u32 {
        self.skipped
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    All,
    ChangedOnly,
    PresentOnly,
}

#[derive(Debug, Clone)]
struct Pattern {
    glob: String,
    mode: Mode,
}

/// Paths that change on their own (drivers, the OS) and should not be reported.
#[derive(Debug, Clone, Default)]
pub struct Noise {
    patterns: Vec<Pattern>,
}

impl Noise {
    /// The built-in list (GPU caches, registry hive, icon cache).
    pub fn builtin() -> Self {
        Noise::parse(include_str!("cwatch_noise.txt"))
    }

    /// Parse the TAB-separated noise format. `%VAR%` is expanded from
    /// the environment; a pattern whose variable is not set is dropped; `~/` patterns apply on
    /// macOS only. Lines starting with `#` and blank lines are ignored.
    pub fn parse(text: &str) -> Self {
        Noise::parse_with(text, &|name| std::env::var(name).ok())
    }

    /// Like `parse`, with the environment supplied (for tests).
    pub fn parse_with(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut patterns = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('\t');
            let raw = fields.next().unwrap_or("").trim();
            let mode = match fields.nth(2).map(str::trim) {
                Some("changed-only") => Mode::ChangedOnly,
                Some("present-only") => Mode::PresentOnly,
                _ => Mode::All,
            };
            if let Some(glob) = expand(raw, env) {
                patterns.push(Pattern {
                    glob: normalize(&glob),
                    mode,
                });
            }
        }
        Noise { patterns }
    }

    pub fn is_noise(&self, path: &Path, kind: ChangeKind) -> bool {
        let text = normalize(&path.to_string_lossy());
        self.patterns.iter().any(|p| {
            let applies = match p.mode {
                Mode::All => true,
                Mode::ChangedOnly => kind == ChangeKind::Modified,
                Mode::PresentOnly => false,
            };
            applies && glob_match(&p.glob, &text)
        })
    }
}

/// Expand `%VAR%` and a leading `~/`. `None` when the pattern cannot apply here.
fn expand(raw: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut text = raw.to_string();
    if let Some(rest) = text.strip_prefix("~/") {
        if cfg!(windows) {
            return None;
        }
        text = format!("{}/{rest}", env("HOME")?);
    }
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('%')?;
        out.push_str(&env(&after[..end])?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn normalize(text: &str) -> String {
    text.replace('\\', "/").to_lowercase()
}

/// `*` matches any run of characters (separators included), `?` any one character.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
