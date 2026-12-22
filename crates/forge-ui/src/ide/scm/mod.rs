mod branch_popup;
pub mod graph;
mod panel;
mod tree;

use forge_core::ipc_repo::{StatusEntry, StatusState};

pub use panel::{NetOp, ScmAction, ScmHead, ScmPanel, ScmScope, sample_diff};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScmGroups {
    pub staged: Vec<StatusEntry>,
    pub changes: Vec<StatusEntry>,
    pub untracked: Vec<StatusEntry>,
    pub conflicts: Vec<StatusEntry>,
}

fn conflicted(entry: &StatusEntry) -> bool {
    entry.index == StatusState::Conflicted || entry.worktree == StatusState::Conflicted
}

fn untracked(entry: &StatusEntry) -> bool {
    entry.index == StatusState::Untracked || entry.worktree == StatusState::Untracked
}

fn staged(entry: &StatusEntry) -> bool {
    !matches!(
        entry.index,
        StatusState::Unmodified | StatusState::Untracked | StatusState::Conflicted
    )
}

fn changed(entry: &StatusEntry) -> bool {
    !matches!(
        entry.worktree,
        StatusState::Unmodified | StatusState::Untracked | StatusState::Conflicted
    )
}

/// Group porcelain entries into the panel's four sections. A file with both staged and
/// unstaged edits intentionally appears in both sections, once for each side of the index.
pub fn group_entries(entries: &[StatusEntry]) -> ScmGroups {
    let mut groups = ScmGroups::default();
    for entry in entries {
        if conflicted(entry) {
            groups.conflicts.push(entry.clone());
            continue;
        }
        if untracked(entry) {
            groups.untracked.push(entry.clone());
            continue;
        }
        if staged(entry) {
            groups.staged.push(entry.clone());
        }
        if changed(entry) {
            groups.changes.push(entry.clone());
        }
    }
    groups
}

pub fn is_staged(entry: &StatusEntry) -> bool {
    !conflicted(entry) && staged(entry)
}
