//! Repository dirtiness tracking. This is a stat/mtime fingerprint plus debounce policy;
//! no filesystem watcher or `notify` dependency is used.

use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

use forge_core::index::IndexError;

/// Cheap repository fingerprint. It intentionally treats all content bytes as opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    files: u64,
    bytes: u64,
    newest_mtime_ms: u64,
    mtime_xor: u64,
}

impl Fingerprint {
    pub fn files(&self) -> u64 {
        self.files
    }

    pub const EMPTY: Self = Fingerprint {
        files: 0,
        bytes: 0,
        newest_mtime_ms: 0,
        mtime_xor: 0,
    };
}

/// Folders never fingerprinted, whatever `.gitignore` says.
const SKIPPED_DIRS: [&str; 5] = [".git", ".codegraph", ".forge", "target", "node_modules"];

/// Scan a small, cheap fingerprint of the files the index would see: `.gitignore`d files and
/// the tool folders above are skipped, so build output and toolchains never cost a walk.
/// Metadata errors for individual files are ignored because the next poll or explicit sync
/// remains the convergence mechanism. Blocking: call it from a blocking thread.
pub fn fingerprint(root: &Path) -> Result<Fingerprint, IndexError> {
    let mut fp = Fingerprint::EMPTY;
    if !root.is_dir() {
        return Err(IndexError::Refused(
            "project root is not a directory".into(),
        ));
    }
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .parents(false)
        .max_depth(Some(64))
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|t| t.is_dir())
                || !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| SKIPPED_DIRS.contains(&name))
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        fp.files = fp.files.saturating_add(1);
        fp.bytes = fp.bytes.wrapping_add(meta.len());
        let ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        fp.newest_mtime_ms = fp.newest_mtime_ms.max(ms);
        fp.mtime_xor ^= ms.rotate_left((fp.files % 63) as u32);
    }
    Ok(fp)
}

/// Quiet-period/capped debounce. Repeated changes settle `quiet` after the last one, but never
/// later than `cap` after the first one.
#[derive(Debug, Clone)]
pub struct Debounce {
    quiet: Duration,
    cap: Duration,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Debounce {
    pub fn new(quiet: Duration, cap: Duration) -> Self {
        Debounce {
            quiet,
            cap,
            first: None,
            last: None,
        }
    }

    pub fn changed(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    pub fn due(&self, now: Instant) -> bool {
        match (self.first, self.last) {
            (Some(first), Some(last)) => {
                now.duration_since(last) >= self.quiet || now.duration_since(first) >= self.cap
            }
            _ => false,
        }
    }

    /// Clear after work has been queued or completed.
    pub fn clear(&mut self) {
        self.first = None;
        self.last = None;
    }

    pub fn pending(&self) -> bool {
        self.first.is_some()
    }
}
