//! Git status badges parsed at the boundary of `git status --porcelain=v2 -z`.

use std::collections::BTreeMap;

use forge_core::ipc_repo::{StatusEntry, StatusState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitBadge {
    Modified,
    Added,
    Deleted,
    Unmerged,
    Untracked,
    Renamed,
    Copied,
}

impl GitBadge {
    pub fn label(self) -> &'static str {
        match self {
            GitBadge::Modified => "M",
            GitBadge::Added => "A",
            GitBadge::Deleted => "D",
            GitBadge::Unmerged => "U",
            GitBadge::Untracked => "?",
            GitBadge::Renamed => "R",
            GitBadge::Copied => "C",
        }
    }
}

fn xy_status(xy: &str, rename: bool) -> Option<GitBadge> {
    let status = xy
        .bytes()
        .find(|c| *c != b'.' && *c != b'U')
        .or_else(|| xy.bytes().find(|c| *c == b'U'))?;
    Some(match status {
        b'M' => GitBadge::Modified,
        b'A' => GitBadge::Added,
        b'D' => GitBadge::Deleted,
        b'U' => GitBadge::Unmerged,
        b'R' if rename => GitBadge::Renamed,
        b'C' if rename => GitBadge::Copied,
        _ => return None,
    })
}

fn utf8_path(bytes: &str) -> Option<String> {
    if bytes.is_empty() || bytes.starts_with('/') || bytes.contains("..") {
        return None;
    }
    Some(bytes.to_owned())
}

fn insert_tracked(out: &mut BTreeMap<String, GitBadge>, record: &str, kind: u8) -> Option<()> {
    let fields: Vec<&str> = record.splitn(11, ' ').collect();
    let xy = fields.get(1)?;
    let path_index = match kind {
        b'1' => 8,
        b'2' => 9,
        b'u' => 10,
        _ => return None,
    };
    let path = utf8_path(fields.get(path_index)?)?;
    let badge = if kind == b'u' {
        GitBadge::Unmerged
    } else {
        xy_status(xy, kind == b'2')?
    };
    out.insert(path, badge);
    Some(())
}

/// Convert the daemon's typed status entries into Explorer badges. The work-tree side wins
/// because it is the state the user sees in the file; clean work trees fall back to the index.
pub fn badges_from_repo_entries(entries: &[StatusEntry]) -> BTreeMap<String, GitBadge> {
    let mut out = BTreeMap::new();
    for entry in entries {
        let state = if entry.worktree == StatusState::Unmodified {
            entry.index
        } else {
            entry.worktree
        };
        let badge = match state {
            StatusState::Modified => Some(GitBadge::Modified),
            StatusState::Added => Some(GitBadge::Added),
            StatusState::Deleted => Some(GitBadge::Deleted),
            StatusState::Untracked => Some(GitBadge::Untracked),
            StatusState::Conflicted => Some(GitBadge::Unmerged),
            StatusState::Renamed => Some(GitBadge::Renamed),
            StatusState::Copied => Some(GitBadge::Copied),
            StatusState::Unmodified => None,
        };
        if let Some(badge) = badge {
            out.insert(entry.path.clone(), badge);
        }
    }
    out
}

/// Parse the `-z` form of porcelain v2 into repository-relative `/` paths.
///
/// Branch headers and ignored entries carry no badge and are dropped. Non-UTF-8 or unsafe
/// paths are dropped rather than guessed at.
pub fn parse_porcelain_v2_z(bytes: &[u8]) -> BTreeMap<String, GitBadge> {
    let mut out = BTreeMap::new();
    let mut records = bytes.split(|b| *b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        if record.starts_with(b"#") {
            continue;
        }
        let Ok(record) = std::str::from_utf8(record) else {
            if record.first() == Some(&b'2') {
                let _original = records.next();
            }
            continue;
        };
        let Some(kind) = record.as_bytes().first().copied() else {
            continue;
        };
        match kind {
            b'1' | b'2' | b'u' => {
                insert_tracked(&mut out, record, kind);
                if kind == b'2' {
                    // Rename/copy entries carry a second NUL-separated path in `-z` output.
                    let _original = records.next();
                }
            }
            b'?' => {
                if let Some(path) = record.strip_prefix("? ").and_then(utf8_path) {
                    out.insert(path, GitBadge::Untracked);
                }
            }
            _ => {}
        }
    }
    out
}
